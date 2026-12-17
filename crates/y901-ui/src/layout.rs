//! 手写 Flex 布局 + 布局缓存。
//!
//! 三个核心保证：
//!
//! 1. **每个节点每次布局最多 measure 一次**。容器必须通过 [`LayoutCache::measure`]
//!    访问子节点，框架在那里去重。
//!
//! 2. **相同约束下重复布局为 O(1)**。`measure` 结果按
//!    `(id, constraints, layout_version, metric_identity(scale_bits, font_generation))` 记忆；
//!    这些身份字段与 dirty 都没变时整棵子树不再进入。
//!
//! 3. **无界约束不会产生 inf / NaN**。[`crate::Constraints::unbounded_main`]
//!    只放宽上限，返回的内容尺寸始终有限；滚动容器的子节点排在**内容坐标系**里，
//!    平移由渲染/命中阶段处理。
//!
//! **已做**：wrap（`Flex::wrap(true)`）、align-items（`Flex::align`）、justify-content、per-child min/max。
//!
//! **仍不做**：absolute（定位逃逸）、aspect-ratio。理由：它们与“所有子控件由父容器分配 rect”
//! 的模型直接冲突；当前层叠需求已由 `Stack` + 各控件自算 rect 满足。

use crate::fasthash::{fast_map, fast_set, FastMap, FastSet};

use crate::color::Color;
use crate::event::{EventResult, UiEvent};
use crate::geometry::{Edges, Rect, Size};
use crate::typography::FontGeneration;
use crate::widget::{
    Align, Axis, Constraints, Dimension, EventCtx, FlexItem, Justify, RenderCtx, Role, Semantics,
    TextMetrics, Widget,
};

// ============================ 布局缓存 ============================

/// 一次布局的统计。测试与线上诊断都用它。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayoutStats {
    /// 真正进入 `Widget::measure` 的次数（缓存命中不算）。
    pub measured: u32,
    /// 被 arrange 的节点数。
    pub arranged: u32,
    /// 整次布局是否被跳过（约束与版本都没变）。
    pub skipped: bool,
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    constraints: Constraints,
    version: u64,
    metric_identity: MetricIdentity,
    size: Size,
    /// 父节点的键（脏传播沿它向上走）。没有父 = 根。
    ///
    /// 放在条目里而不是单独的 `parents` 表：每个被测节点因此少一次哈希插入
    /// （11k 节点 × 每帧一次，实测是笔不小的开销），内存也少一张表。
    parent: Option<u64>,
    /// 在哪个"脏世代"被标脏；`<= finish_serial` 表示已在本轮消耗掉。
    ///
    /// 用世代号替代 `dirty: HashSet<u64>`：清理脏标记从"每帧 clear 一个集合"
    /// 变成 `finish_serial = serial` 一次赋值（O(1)），`is_fresh` 也从
    /// "查集合 + 查条目"两次哈希降到**一次查条目**。
    dirty_serial: u64,
}

/// 影响布局尺寸的当前字体引擎实例度量身份。
///
/// `scale` 使用精确位模式：任意 bit 变化都只允许保守 miss，不能因浮点容差
/// 命中旧布局。`font_generation` 由 `(FontContextIdentity, FontContextRevision)`
/// 组成：重建后端并创建新上下文时 identity 变化，同一上下文内的字体资源/策略
/// 变化时 revision 变化。尚未接入 `FontContext` 的旧后端通过
/// [`crate::TextMetrics::font_generation`] 的默认实现编码旧 `font_revision`；
/// 这种 legacy generation 不跨 backend 唯一，替换 legacy backend 且 `UiTree`
/// 存活时必须显式清空布局缓存。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MetricIdentity {
    scale_bits: u32,
    font_generation: FontGeneration,
}

impl MetricIdentity {
    fn from_metrics(metrics: &dyn TextMetrics) -> Self {
        Self {
            scale_bits: metrics.scale().to_bits(),
            font_generation: metrics.font_generation(),
        }
    }
}

/// 节点 id → 64 位缓存键（FNV-1a）。
///
/// 为什么不用 `String` 做键：每次 measure 都要 `id.to_string()`（堆分配）+
/// SipHash（比 FNV 慢数倍），10k 节点的全量重排会因此多花毫秒级。
/// FNV-1a 对短 ASCII id 足够分散，且零分配。
/// 把节点 id 哈希成 `u64`（FNV-1a）。公开供 `UiTree` 的索引表复用。
pub fn id_key(id: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in id.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// **节点的规范键**（唯一入口）：`cache_key()` 有值就用它，否则退回 `id_key(id)`。
///
/// 为什么必须只有这一个入口：框架里"按 id 查"（`rect_of`/`invalidate`/`mark_dirty`）
/// 与"按节点查"（`measure`/`rebuild_indices`/墨迹边距）如果各自推导键，一旦某个控件
/// 返回了**不是 `id_key(id)`** 的 `cache_key()`，两边就会指向不同的桶 ——
/// `invalidate(id)` 静默失效、跳过布局的判断永远不命中、墨迹边距丢失。
///
/// 因此 `Widget::cache_key()` 的契约被收紧为：**只能是 `id_key(self.id())` 的预算缓存**。
/// 违反时在调试构建里直接断言失败（而不是让线上出现"某些节点不刷新"这种幽灵问题）。
pub(crate) fn key_of(node: &dyn crate::widget::Widget) -> u64 {
    let id_key = id_key(node.id());
    match node.cache_key() {
        Some(k) => {
            debug_assert_eq!(
                k,
                id_key,
                "Widget::cache_key() 必须等于 id_key(id())（id = {:?}）：它只能当作 id 键的\
                 预算缓存，不能当作自定义键。自定义键会让按 id 的查询（rect_of/invalidate）\
                 与按节点的查询（measure/rebuild_indices）指向不同的桶。",
                node.id()
            );
            k
        }
        None => id_key,
    }
}

/// 布局缓存：记忆化 + 脏传播。
pub struct LayoutCache {
    entries: FastMap<u64, Entry>,
    /// 当前 intrinsic 查询作用域的临时条目。
    ///
    /// 只在 `intrinsic_depth > 0` 时读写；进入最外层查询时清空，退出最外层
    /// 查询时再次清空。查询条目 parent 恒为 `None`，不得参与正式 dirty 传播。
    intrinsic_entries: FastMap<u64, Entry>,
    /// intrinsic 查询嵌套深度。它是调用栈状态，不是缓存数据：正常返回或 panic
    /// 由 `with_intrinsic` 恢复；`begin_layout` 作为正式布局边界会重置它。
    /// `clear` / `mark_all_dirty` 只清缓存条目，不得改变当前查询作用域。
    /// 正式 entries 始终不受影响。
    intrinsic_depth: u32,
    /// **还没有条目**就被标脏的节点（首帧、新挂载）。
    ///
    /// 它们本来就不可能 fresh（无条目 ⇒ 未测量），所以不参与 `is_fresh`；
    /// 只在 `is_dirty()` 查询与 `finish_layout` 里用到。
    unseen_dirty: FastSet<u64>,
    /// 脏世代号（只增不减）。
    serial: u64,
    /// 已消耗到的世代号：`entry.dirty_serial <= finish_serial` ⇒ 干净。
    finish_serial: u64,
    /// 当前正在测量的祖先链（用于填写 `parents`）。
    stack: Vec<u64>,
    stats: LayoutStats,
}

impl Default for LayoutCache {
    fn default() -> Self {
        Self::new()
    }
}

impl LayoutCache {
    /// 建立空缓存。
    pub fn new() -> Self {
        Self {
            entries: fast_map(),
            intrinsic_entries: fast_map(),
            intrinsic_depth: 0,
            unseen_dirty: fast_set(),
            serial: 1,
            finish_serial: 0,
            stack: Vec::new(),
            stats: LayoutStats::default(),
        }
    }

    /// 统计信息（命中/未命中/节点数），用于评估缓存是否有效。
    pub fn stats(&self) -> LayoutStats {
        self.stats
    }

    /// 标记某节点的尺寸可能变化：它自己和所有祖先都要重测。
    pub fn mark_dirty(&mut self, id: &str) {
        self.mark_dirty_key(id_key(id));
    }

    /// 同 [`Self::mark_dirty`]，但直接收 64 位键（内部走这条，省一次散列）。
    pub fn mark_dirty_key(&mut self, key: u64) {
        let serial = self.serial;
        let mut cursor = Some(key);
        let mut guard = 0usize;
        while let Some(current) = cursor {
            match self.entries.get_mut(&current) {
                Some(entry) => {
                    if entry.dirty_serial > self.finish_serial {
                        // 已经是脏的：祖先在上次标脏时必然也标过（脏传播是整条链）
                        break;
                    }
                    entry.dirty_serial = serial;
                    cursor = entry.parent;
                }
                None => {
                    // 没有条目 ⇒ 本来就无法 fresh；只为 `is_dirty()` 记一笔
                    self.unseen_dirty.insert(current);
                    break;
                }
            }
            guard += 1;
            if guard > 4096 {
                break; // 防御错误数据形成环
            }
        }
    }

    /// 整棵树失效（主题变更、字体变化等）。
    pub fn mark_all_dirty(&mut self) {
        self.entries.clear();
        self.intrinsic_entries.clear();
        self.unseen_dirty.clear();
    }

    /// 清空缓存；主题或字体变化后必须调用，否则旧度量会被复用。
    pub fn clear(&mut self) {
        self.entries.clear();
        self.intrinsic_entries.clear();
        self.unseen_dirty.clear();
    }

    /// **忘掉一个节点**：子树被卸载时调用（`UiTree::remove_node`）。
    ///
    /// 为什么必须清：条目身份是
    /// `(id_key, constraints, layout_version, metric_identity(scale_bits, font_revision), dirty)`，
    /// 而"新实例"的
    /// `layout_version()` 又从 0 开始 —— 只要视口与约束没变，`is_fresh_by_key` 就会命中
    /// 旧实例的条目并**直接返回旧尺寸、跳过 `measure`**。
    /// 表现：同一 id 重建的控件保留旧尺寸/旧内部状态（内容变长被截断、
    /// `ScrollView` 没跑过 measure 导致滚不动）。
    ///
    /// `parents` 也要一起删：否则脏传播会沿"已经不存在的父链"走，
    /// id 复用后甚至可能形成环，让 `mark_dirty` 提前停下、根部不被标脏。
    pub fn forget(&mut self, key: u64) {
        self.entries.remove(&key);
        self.intrinsic_entries.remove(&key);
        self.unseen_dirty.remove(&key);
    }

    /// 某节点上次测得的原始尺寸快照（不校验 constraints、version、dirty 或
    /// metric identity）。布局路径不得裸用；`size_for_arrange` 已走 identity、
    /// version 与 dirty 的 checked 路径。
    pub fn last_size(&self, id: &str) -> Option<Size> {
        self.entries.get(&id_key(id)).map(|e| e.size)
    }

    /// 某节点在本次布局里是否需要重新测量。
    pub fn is_dirty(&self, id: &str) -> bool {
        let key = id_key(id);
        match self.entries.get(&key) {
            Some(entry) => entry.dirty_serial > self.finish_serial,
            None => self.unseen_dirty.contains(&key),
        }
    }

    fn is_fresh(
        &self,
        id: &str,
        constraints: Constraints,
        version: u64,
        identity: MetricIdentity,
    ) -> bool {
        self.is_fresh_by_key(id_key(id), constraints, version, identity)
    }

    /// 同 [LayoutCache::is_fresh]，但直接收 u64 键（measure 路径少做一次哈希）。
    ///
    /// **只查一次表**（旧实现先查 `dirty` 集合再查 `entries`，每个节点两次哈希）。
    fn is_fresh_by_key(
        &self,
        key: u64,
        constraints: Constraints,
        version: u64,
        identity: MetricIdentity,
    ) -> bool {
        let entries = if self.intrinsic_depth > 0 {
            &self.intrinsic_entries
        } else {
            &self.entries
        };
        match entries.get(&key) {
            Some(entry) => {
                entry.dirty_serial <= self.finish_serial
                    && entry.version == version
                    && entry.constraints == constraints
                    && entry.metric_identity == identity
            }
            None => false,
        }
    }

    /// **测量入口**：所有容器都必须用它访问子节点。
    ///
    /// 命中缓存时直接返回，不进入 `Widget::measure`，整棵子树被切断。
    pub fn measure(
        &mut self,
        widget: &mut dyn Widget,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
    ) -> Size {
        // 优先用 widget 自报的键（容器在构造时算好），避免字符串哈希
        let key = key_of(widget);
        let version = widget.layout_version();
        let identity = MetricIdentity::from_metrics(metrics);
        let intrinsic = self.intrinsic_depth > 0;

        // **一次查表**完成"是否可跳过"判断
        if self.is_fresh_by_key(key, constraints, version, identity) {
            let entries = if intrinsic {
                &self.intrinsic_entries
            } else {
                &self.entries
            };
            return entries.get(&key).map(|e| e.size).unwrap_or(Size::ZERO);
        }

        // 父键取自测量栈（根没有父）；写进条目，省掉单独的 `parents` 表。
        //
        // **深度 0 的测量要保留已记录的父**：有些控件在 `arrange` 里直接调子控件的
        // `Widget::measure`（不经过本缓存，于是测量栈是空的），那条路径会把
        // "父 = None" 写进条目、把原本正确的父链抹掉 —— 之后 `mark_dirty` 沿父链
        // 上溯时在第一层就断了，根永远不失效、布局被错误跳过。
        // 旧实现用独立的 `parents` 表时天然没这个坑（表只在栈非空时才写），
        // 这里显式保留同样的语义。
        let parent = if intrinsic {
            None
        } else {
            match self.stack.last().copied() {
                Some(p) => Some(p),
                None => self.entries.get(&key).and_then(|e| e.parent),
            }
        };

        let size = if intrinsic {
            widget.measure_intrinsic(metrics, constraints, self)
        } else {
            self.stats.measured += 1;
            self.stack.push(key);
            let size = widget.measure(metrics, constraints, self);
            self.stack.pop();
            size
        };

        let entry = Entry {
            constraints,
            version,
            metric_identity: identity,
            size,
            parent,
            // 0 = 本世代已消耗（刚测完就是干净的）
            dirty_serial: 0,
        };
        if intrinsic {
            self.intrinsic_entries.insert(key, entry);
        } else {
            self.entries.insert(key, entry);
        }
        size
    }

    /// 在 intrinsic 查询作用域内执行一次测量。
    ///
    /// 用闭包是为了让 trait 默认方法不必把 `&mut Self` 强转成 `&mut dyn Widget`，
    /// 从而保持 `Widget::min_content_size/max_content_size` 的对象安全。
    /// 外部自定义控件也可以用它隔离自己的后代查询。
    ///
    /// 查询期间 `measure` 只读写 `intrinsic_entries`，不会改正式 Entry、parent
    /// 链或 dirty 世代。查询表只在最外层查询存活，嵌套查询共享同一张表。
    /// 正常返回和 panic 都会退出作用域；最外层退出时清空查询表，panic 随后
    /// 通过 `resume_unwind` 原样重抛。
    pub fn with_intrinsic<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let outer_depth = self.intrinsic_depth;
        let top_level = outer_depth == 0;
        if top_level {
            self.intrinsic_entries.clear();
        }
        self.intrinsic_depth = outer_depth + 1;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self)));
        // 退出时恢复到进入前的深度，而不是盲目 `-= 1`，避免第三方控件触发
        // debug 下溢。`clear()` / `mark_all_dirty()` 不会改变查询深度。
        self.intrinsic_depth = outer_depth;
        if top_level {
            self.intrinsic_entries.clear();
        }
        match result {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    /// arrange 阶段取尺寸：优先复用上次测量结果，取不到才补测。
    pub fn size_for_arrange(
        &mut self,
        widget: &mut dyn Widget,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
    ) -> Size {
        let key = key_of(widget);
        let version = widget.layout_version();
        let identity = MetricIdentity::from_metrics(metrics);
        if let Some(size) = self.arrange_size_by_key(key, version, identity) {
            return size;
        }
        self.measure(widget, metrics, constraints)
    }

    /// arrange 复用不比较 constraints，但必须确认条目属于当前控件实例和当前
    /// 全局度量环境，且没有待消费的脏标记。
    fn arrange_size_by_key(
        &self,
        key: u64,
        version: u64,
        identity: MetricIdentity,
    ) -> Option<Size> {
        let entries = if self.intrinsic_depth > 0 {
            &self.intrinsic_entries
        } else {
            &self.entries
        };
        entries
            .get(&key)
            .filter(|entry| {
                entry.dirty_serial <= self.finish_serial
                    && entry.version == version
                    && entry.metric_identity == identity
            })
            .map(|entry| entry.size)
    }

    fn begin_layout(&mut self) {
        self.intrinsic_entries.clear();
        self.intrinsic_depth = 0;
        self.stats = LayoutStats::default();
    }

    fn finish_layout(&mut self) {
        // 把这一轮的所有脏标记**一次性消费掉**：`dirty_serial <= finish_serial` ⇒ 干净。
        //
        // 旧实现在这里 `dirty.clear()`：虽然也是 O(1)，但每个被测节点都要
        // `dirty.remove(&key)` 一次哈希（11k 节点 = 11k 次）。换成世代号后
        // 这两次哈希（remove + is_fresh 的 contains）都消失了。
        self.finish_serial = self.serial;
        self.unseen_dirty.clear();
        self.serial = self.serial.wrapping_add(1);
        if self.serial == 0 {
            // 极端情况（u64 回绕）：清表重来，避免"世代号撞上历史值"导致漏重测
            self.entries.clear();
            self.serial = 1;
            self.finish_serial = 0;
        }
    }
}

// ============================ Flex 算法 ============================

/// 容器测量：返回内容 + padding 后的期望尺寸。
pub fn flex_measure(
    axis: Axis,
    padding: Edges,
    gap: f32,
    children: &mut [Box<dyn Widget>],
    metrics: &dyn TextMetrics,
    constraints: Constraints,
    cache: &mut LayoutCache,
) -> Size {
    let mut measured = Vec::new();
    flex_measure_into(
        axis,
        padding,
        gap,
        children,
        metrics,
        constraints,
        cache,
        &mut measured,
    )
}

/// 解析 min/max 用的 `Dimension`（**`Px` 要乘 DPI 缩放**）。
///
/// 为什么必须乘：`width: Px(100)` 这类"尺寸"在 `flex_measure_into` 里已经乘过
/// `metrics.scale()`，而 min/max 若按原始 `Px` 解析，就等于"尺寸按逻辑像素、上下界
/// 按物理像素"——125% DPI 下 `width(100).max_width(120)` 会被 120 卡住（本意是 125），
/// 150%/200% 下更明显。`Percent` 的基数 `avail` 本来就是物理像素，`Auto` 与之无关。
fn resolve_bound(d: Dimension, avail: f32, content: f32, scale: f32) -> f32 {
    match d {
        Dimension::Px(v) => v * scale,
        other => other.resolve(avail, content),
    }
}

/// 把某轴的尺寸 clamp 到 `[min, max]`；若 `avail` 有限则上限也不超过 `avail`
/// （**`min > avail` 时退化为 `avail`**，不溢出父容器）。
///
/// `scale`：`min`/`max` 里的 `Px` 是**逻辑像素**，要按 DPI 缩放（见 `resolve_bound`）。
fn clamp_axis(v: f32, min: Dimension, max: Dimension, avail: f32, scale: f32) -> f32 {
    let floor = resolve_bound(min, avail, 0.0, scale).max(0.0);
    let ceil = match max {
        Dimension::Auto => f32::INFINITY,
        d => resolve_bound(d, avail, v, scale),
    };
    let mut out = v.max(floor).min(ceil);
    if !out.is_finite() {
        out = v;
    }
    if avail.is_finite() {
        out = out.min(avail.max(0.0));
    }
    out
}

/// 同 [`clamp_axis`]，但**不把结果压回 `avail`**。
///
/// 用途：`height_for_width` 回填的是内容真实需要的高度。父容器太矮时可以
/// 溢出（交给外层滚动/裁切），但不能为了“塞进当前槽位”把文本高度截短。
pub(crate) fn clamp_axis_content(
    v: f32,
    min: Dimension,
    max: Dimension,
    avail: f32,
    scale: f32,
) -> f32 {
    if !v.is_finite() {
        return 0.0;
    }
    let floor = resolve_bound(min, avail, 0.0, scale).max(0.0);
    let ceil = match max {
        Dimension::Auto => f32::INFINITY,
        d => resolve_bound(d, avail, v, scale),
    };
    let out = v.max(floor).min(ceil);
    if out.is_finite() {
        out.max(0.0)
    } else {
        v.max(0.0)
    }
}

/// 把 `(main, cross)` 按主/交叉轴各自的 min/max clamp（两处共用）。
fn clamp_pair(
    axis: Axis,
    item: FlexItem,
    main_avail: f32,
    cross_avail: f32,
    main: f32,
    cross: f32,
    scale: f32,
) -> (f32, f32) {
    let (mw, mh, cw, ch) = match axis {
        Axis::Horizontal => (
            item.min_width,
            item.max_width,
            item.min_height,
            item.max_height,
        ),
        Axis::Vertical => (
            item.min_height,
            item.max_height,
            item.min_width,
            item.max_width,
        ),
    };
    (
        clamp_axis(main, mw, mh, main_avail, scale),
        clamp_axis(cross, cw, ch, cross_avail, scale),
    )
}

/// 布局尺寸比较的容差。
///
/// DPI 缩放、百分比与 `f32` 累加会产生 1e-4 量级误差；用固定容差避免
/// "同一个 rect 每次 arrange 都判定为变化"的抖动。
fn size_approx_eq(a: Size, b: Size) -> bool {
    (a.w - b.w).abs() <= 0.01 && (a.h - b.h).abs() <= 0.01
}

/// 按**最终内容盒**重新解析子项的 `Dimension::Percent`。
///
/// 只改百分比；`Px` 在 measure 时已按 DPI 缩放，`Auto` / `Flex` 保持内容
/// 或分配语义。`rebase_width` / `rebase_height` 用于"只知道一个轴"的
/// `height_for_width`：父容器只知道最终宽度，高度仍在推导中，不能按未知的
/// 高度重解析百分比。
fn rebase_percent_sizes(
    measured: &mut [(Size, FlexItem)],
    inner: Size,
    scale: f32,
    rebase_width: bool,
    rebase_height: bool,
) {
    for (size, item) in measured.iter_mut() {
        if rebase_width {
            if let Dimension::Percent(p) = item.width {
                let base = inner.w;
                if base.is_finite() && base >= 0.0 {
                    size.w = clamp_axis(
                        base * (p / 100.0),
                        item.min_width,
                        item.max_width,
                        base,
                        scale,
                    );
                }
            }
        }
        if rebase_height {
            if let Dimension::Percent(p) = item.height {
                let base = inner.h;
                if base.is_finite() && base >= 0.0 {
                    size.h = clamp_axis(
                        base * (p / 100.0),
                        item.min_height,
                        item.max_height,
                        base,
                        scale,
                    );
                }
            }
        }
    }
}

/// 从 measure 快照汇总"自然内容盒"（不含 padding）。
///
/// 这不是 `constraints.constrain` 之后的尺寸：百分比子项在 measure 时可能把
/// 自然尺寸撑得比父级上限更大。arrange 只有拿到**未被父级钳制**的自然尺寸，
/// 才能判断"最终 rect 是否真的与 measure 不同"。
fn natural_inner_size(axis: Axis, measured: &[(Size, FlexItem)], gap: f32) -> Size {
    let mut main = 0.0f32;
    let mut cross = 0.0f32;
    for (size, _) in measured {
        let (m, c) = match axis {
            Axis::Horizontal => (size.w, size.h),
            Axis::Vertical => (size.h, size.w),
        };
        main += m;
        cross = cross.max(c);
    }
    if measured.len() > 1 {
        main += gap * (measured.len() - 1) as f32;
    }
    match axis {
        Axis::Horizontal => Size::new(main, cross),
        Axis::Vertical => Size::new(cross, main),
    }
}

/// 把子项自报的内容尺寸与自身 `FlexItem` 合并成 measure 快照尺寸。
///
/// 与单行 Flex 的解析规则完全一致：`Px` 按 DPI 缩放、`Percent` 按父级
/// 可用轴解析（无界时退回内容）、`Auto` / `Flex` 取内容，最后应用 min/max。
/// wrap 分支也必须走同一套规则，否则 `Px` / `Percent` 会被分行阶段忽略。
fn resolve_item_size(
    axis: Axis,
    item: FlexItem,
    inner_max: Size,
    content: Size,
    scale: f32,
) -> Size {
    let (main_dim, cross_dim) = match axis {
        Axis::Horizontal => (item.width, item.height),
        Axis::Vertical => (item.height, item.width),
    };
    let (main_content, cross_content) = match axis {
        Axis::Horizontal => (content.w, content.h),
        Axis::Vertical => (content.h, content.w),
    };
    let (main_avail, cross_avail) = match axis {
        Axis::Horizontal => (inner_max.w, inner_max.h),
        Axis::Vertical => (inner_max.h, inner_max.w),
    };
    let main = match main_dim {
        Dimension::Px(v) => v * scale,
        Dimension::Percent(p) if main_avail.is_finite() => main_avail * (p / 100.0),
        Dimension::Percent(_) | Dimension::Flex(_) | Dimension::Auto => main_content,
    };
    let cross = match cross_dim {
        Dimension::Px(v) => v * scale,
        Dimension::Percent(p) if cross_avail.is_finite() => cross_avail * (p / 100.0),
        Dimension::Percent(_) => cross_content,
        Dimension::Flex(_) | Dimension::Auto => cross_content,
    };
    let (main, cross) = clamp_pair(axis, item, main_avail, cross_avail, main, cross, scale);
    match axis {
        Axis::Horizontal => Size::new(main, cross),
        Axis::Vertical => Size::new(cross, main),
    }
}

/// 同 [`flex_measure`]，额外把每个子节点的 `(实测尺寸, flex 参数)` 写进 `measured`。
///
/// 让 `arrange` 能直接复用测量结果（省掉每子节点一次 id 哈希）。
///
/// 详细约束与无界处理见函数体内注释。
#[allow(clippy::too_many_arguments)] // 与 d3d11::draw_scene 一致：参数就是布局所需的最小集合
pub fn flex_measure_into(
    axis: Axis,
    padding: Edges,
    gap: f32,
    children: &mut [Box<dyn Widget>],
    metrics: &dyn TextMetrics,
    constraints: Constraints,
    cache: &mut LayoutCache,
    measured: &mut Vec<(Size, FlexItem)>,
) -> Size {
    flex_measure_into_with_align(
        axis,
        padding,
        gap,
        Align::Stretch,
        children,
        metrics,
        constraints,
        cache,
        measured,
    )
}

/// 同 [`flex_measure_into`]，但带上交叉轴对齐方式。
///
/// `Align::Stretch` 会让 `Dimension::Auto` 的交叉轴尺寸拿满可用空间；第二遍
/// `height_for_width` 必须用这个**最终宽度**，不能再用首次测量的内容宽，否则
/// `Flex::column(...).align(Stretch)` 里的自动换行文本会按错误宽度回填高度。
#[allow(clippy::too_many_arguments)]
pub fn flex_measure_into_with_align(
    axis: Axis,
    padding: Edges,
    gap: f32,
    align: Align,
    children: &mut [Box<dyn Widget>],
    metrics: &dyn TextMetrics,
    constraints: Constraints,
    cache: &mut LayoutCache,
    measured: &mut Vec<(Size, FlexItem)>,
) -> Size {
    flex_measure_into_with_align_flag(
        axis,
        padding,
        gap,
        align,
        children,
        metrics,
        constraints,
        cache,
        measured,
    )
    .0
}

/// [`flex_measure_into_with_align`] 的带诊断版本。
///
/// 第二个返回值表示本次测量是否发现至少一个子项实现了宽度相关高度。
/// `Flex` 用它决定是否把自己的 `height_for_width` 继续向上传播；普通调用方
/// 只需要尺寸，继续用无 flag 的包装函数。
#[allow(clippy::too_many_arguments)]
pub fn flex_measure_into_with_align_flag(
    axis: Axis,
    padding: Edges,
    gap: f32,
    align: Align,
    children: &mut [Box<dyn Widget>],
    metrics: &dyn TextMetrics,
    constraints: Constraints,
    cache: &mut LayoutCache,
    measured: &mut Vec<(Size, FlexItem)>,
) -> (Size, bool) {
    let scale = metrics.scale();
    measured.clear();
    // 主轴无界时，子节点在主轴方向不设上限（ScrollView 场景）
    let inner_max = Size::new(
        if constraints.is_unbounded(Axis::Horizontal) {
            f32::INFINITY
        } else {
            (constraints.max.w - padding.horizontal()).max(0.0)
        },
        if constraints.is_unbounded(Axis::Vertical) {
            f32::INFINITY
        } else {
            (constraints.max.h - padding.vertical()).max(0.0)
        },
    );

    let mut main_total = 0.0f32;
    let mut cross_max = 0.0f32;
    let mut visible = 0usize;
    let mut supports_width_dependent = false;

    for child in children.iter_mut() {
        let item = child.flex();
        let size = cache.measure(child.as_mut(), metrics, Constraints::loose(inner_max));
        supports_width_dependent |= child.is_width_dependent_height();
        let _ = &size;

        let (main_dim, cross_dim) = match axis {
            Axis::Horizontal => (item.width, item.height),
            Axis::Vertical => (item.height, item.width),
        };
        let (main_content, cross_content) = match axis {
            Axis::Horizontal => (size.w, size.h),
            Axis::Vertical => (size.h, size.w),
        };

        let main = match main_dim {
            Dimension::Px(v) => v * scale,
            Dimension::Percent(p) => {
                let base = match axis {
                    Axis::Horizontal => inner_max.w,
                    Axis::Vertical => inner_max.h,
                };
                if base.is_finite() {
                    base * (p / 100.0)
                } else {
                    main_content // 无界主轴不能算百分比
                }
            }
            Dimension::Flex(_) | Dimension::Auto => main_content,
        };
        let cross = match cross_dim {
            Dimension::Px(v) => v * scale,
            Dimension::Percent(p) => {
                let base = match axis {
                    Axis::Horizontal => inner_max.h,
                    Axis::Vertical => inner_max.w,
                };
                if base.is_finite() {
                    base * (p / 100.0)
                } else {
                    cross_content
                }
            }
            _ => cross_content,
        };

        // **min/max clamp**（在尺寸解析之后、累加之前）。
        // 默认 min=Px(0)/max=Auto 时不改变任何值 —— 与加该能力前逐像素一致。
        let (main, cross) = clamp_pair(
            axis,
            item,
            match axis {
                Axis::Horizontal => inner_max.w,
                Axis::Vertical => inner_max.h,
            },
            match axis {
                Axis::Horizontal => inner_max.h,
                Axis::Vertical => inner_max.w,
            },
            main,
            cross,
            scale,
        );
        main_total += main;
        cross_max = cross_max.max(cross);
        visible += 1;
        // **存"解析后的尺寸"而不是控件自报的尺寸**：这是 measure 与 arrange
        // 对 `Px`/`Percent` 达成一致的关键。旧实现存自报尺寸，arrange 再按容器的
        // 实际 rect 重算一次百分比 —— 只要容器尺寸是内容驱动的（自动高度 + `Align::Center`），
        // 两处就会得出不同结果：量出 100 高的列，子项摆进去只有 50 高（列里留空洞）。
        measured.push((
            match axis {
                Axis::Horizontal => Size::new(main, cross),
                Axis::Vertical => Size::new(cross, main),
            },
            item,
        ));
    }

    // 第二遍：宽度已知后，让文字类控件按最终宽度回填高度。
    //
    // 默认实现返回 `None`，因此旧控件不会进入下面任何计算，测量结果与加
    // `height_for_width` 之前完全一致。只有真正返回 `Some` 时才重算主轴/交叉轴
    // 汇总，避免默认路径新增分配和虚调用之外的副作用。
    let mut width_dependent = false;
    if supports_width_dependent && !measured.is_empty() {
        let main_avail = match axis {
            Axis::Horizontal => inner_max.w,
            Axis::Vertical => inner_max.h,
        };
        let cross_avail = match axis {
            Axis::Horizontal => inner_max.h,
            Axis::Vertical => inner_max.w,
        };
        let gaps = gap * measured.len().saturating_sub(1) as f32;
        let mut fixed_total = 0.0f32;
        let mut flex_total = 0.0f32;
        for (size, item) in measured.iter() {
            let main_dim = match axis {
                Axis::Horizontal => item.width,
                Axis::Vertical => item.height,
            };
            if let Some(factor) = main_dim.flex_factor() {
                flex_total += factor;
            } else {
                fixed_total += match axis {
                    Axis::Horizontal => size.w,
                    Axis::Vertical => size.h,
                };
            }
        }
        let leftover = (main_avail - fixed_total - gaps).max(0.0);

        let mut changed = false;
        for (idx, child) in children.iter_mut().enumerate() {
            if !child.is_width_dependent_height() {
                continue;
            }
            let (size, item) = measured[idx];
            let main_dim = match axis {
                Axis::Horizontal => item.width,
                Axis::Vertical => item.height,
            };
            let (size_main, size_cross) = match axis {
                Axis::Horizontal => (size.w, size.h),
                Axis::Vertical => (size.h, size.w),
            };
            let main = match main_dim.flex_factor() {
                Some(factor) if flex_total > 0.0 => leftover * factor / flex_total,
                _ => size_main,
            };
            let (main, cross) =
                clamp_pair(axis, item, main_avail, cross_avail, main, size_cross, scale);
            let width = match axis {
                Axis::Horizontal => main,
                Axis::Vertical => {
                    let auto_width = matches!(item.width, Dimension::Auto);
                    let resolved = if auto_width && align == Align::Stretch {
                        cross_avail
                    } else {
                        cross
                    };
                    if resolved.is_finite() {
                        resolved.min(cross_avail.max(0.0))
                    } else {
                        cross
                    }
                }
            };
            // `Stretch` 只是把 `Auto` 宽度扩到可用空间，不能绕过 `max_width`。
            // arrange 里的 `clamp_pair` 会做同样的钳制，两遍必须使用同一个宽度。
            let width = if axis == Axis::Vertical {
                clamp_axis(width, item.min_width, item.max_width, cross_avail, scale)
            } else {
                width
            };
            if !width.is_finite() || !matches!(item.height, Dimension::Auto) {
                continue;
            }
            let Some(height) = child.height_for_width(metrics, width.max(0.0), cache) else {
                continue;
            };
            let avail = match axis {
                Axis::Horizontal => cross_avail,
                Axis::Vertical => main_avail,
            };
            let height = clamp_axis_content(height, item.min_height, item.max_height, avail, scale);
            match axis {
                Axis::Horizontal => measured[idx].0.h = height,
                Axis::Vertical => measured[idx].0.h = height,
            }
            changed = true;
            width_dependent = true;
        }

        if changed {
            main_total = 0.0;
            cross_max = 0.0;
            visible = 0;
            for (size, _) in measured.iter() {
                let (main, cross) = match axis {
                    Axis::Horizontal => (size.w, size.h),
                    Axis::Vertical => (size.h, size.w),
                };
                main_total += main;
                cross_max = cross_max.max(cross);
                visible += 1;
            }
        }
    }

    if visible > 1 {
        main_total += gap * (visible - 1) as f32;
    }

    let (w, h) = match axis {
        Axis::Horizontal => (
            main_total + padding.horizontal(),
            cross_max + padding.vertical(),
        ),
        Axis::Vertical => (
            cross_max + padding.horizontal(),
            main_total + padding.vertical(),
        ),
    };

    // 关键：返回的永远是有限的内容尺寸
    (constraints.constrain(Size::new(w, h)), width_dependent)
}

/// 容器排布：把 `rect` 内的空间分给子组件并逐个 `arrange`。
///
/// 尺寸全部来自缓存，因此 arrange 阶段**不会**触发 `Widget::measure`。
pub fn flex_arrange(
    axis: Axis,
    padding: Edges,
    gap: f32,
    children: &mut [Box<dyn Widget>],
    rect: Rect,
    metrics: &dyn TextMetrics,
    cache: &mut LayoutCache,
) {
    flex_arrange_with(
        axis,
        padding,
        gap,
        Align::Stretch,
        Justify::Start,
        children,
        rect,
        metrics,
        cache,
        &[],
    );
}

/// 同 [`flex_arrange`]，但**优先复用** `measured`（来自 [`flex_measure_into`]）。
///
/// 命中复用条件：长度一致。此时不再查 `LayoutCache`、不再调 `child.flex()`。
#[allow(clippy::too_many_arguments)] // 同 flex_arrange + 一个 measured 复用参数
pub fn flex_arrange_with(
    axis: Axis,
    padding: Edges,
    gap: f32,
    align: Align,
    justify: Justify,
    children: &mut [Box<dyn Widget>],
    rect: Rect,
    metrics: &dyn TextMetrics,
    cache: &mut LayoutCache,
    measured: &[(Size, FlexItem)],
) {
    // 尺寸本身消费的是 measure 阶段**已经缩放**的解析值；但 `min/max` 是 `Dimension`，
    // 每次 clamp 都要用**同一个** DPI 缩放去解析（见 `resolve_bound`），所以这里仍需 metrics。
    if children.is_empty() {
        return;
    }
    let inner = rect.inset(padding);
    let (main_avail, cross_avail) = match axis {
        Axis::Horizontal => (inner.w, inner.h),
        Axis::Vertical => (inner.h, inner.w),
    };

    // 第一遍：固定尺寸 + flex 因子（全部走缓存）
    //
    // **正常路径不再分配 `sizes`**：`measured.len() == children.len()` 时
    // "第 i 个子项解析后的尺寸"就是 `measured[i].0`，没必要再拷一份到新 Vec。
    // 旧实现每个容器都 `Vec::with_capacity(n)` —— 11k 节点的树有 1113 个容器，
    // 一次重排就是 1113 次分配（`perf_alloc` 的 `cold_allocs` 正好也是 1113）。
    // 只有"测量快照与子项数量不一致"（增删子节点的那一帧）才临时建一份。
    let mut fixed_total = 0.0f32;
    let mut flex_total = 0.0f32;
    let reuse = measured.len() == children.len();
    let mut fallback: Vec<Size> = Vec::new();
    if !reuse {
        fallback.reserve(children.len());
    }

    for (idx, child) in children.iter_mut().enumerate() {
        // 复用 measure 阶段的成果：省掉一次 id 哈希 + 一次 flex() 虚调用
        let (size, item) = if reuse {
            measured[idx]
        } else {
            let s =
                cache.size_for_arrange(child.as_mut(), metrics, Constraints::loose(inner.size()));
            fallback.push(s);
            (s, child.flex())
        };
        let main_dim = match axis {
            Axis::Horizontal => item.width,
            Axis::Vertical => item.height,
        };

        if let Some(factor) = main_dim.flex_factor() {
            flex_total += factor;
        } else {
            // 一律用 measure 解析好的尺寸：`Px`/`Percent` 不再在这里二次解析。
            fixed_total += match axis {
                Axis::Horizontal => size.w,
                Axis::Vertical => size.h,
            };
        }
    }
    let size_of = |i: usize| if reuse { measured[i].0 } else { fallback[i] };

    // 竖直 Flex 的第二遍预扫：主轴高度可能随最终宽度变化。先只对
    // `height: Auto` 的子项询问一次；只有真的返回 `Some` 才建立高度表，
    // 因此所有旧控件仍走原来的零分配快路径。
    let mut adjusted_main: Option<Vec<f32>> = None;
    if axis == Axis::Vertical {
        for (idx, child) in children.iter_mut().enumerate() {
            let (size, item) = if reuse {
                measured[idx]
            } else {
                (fallback[idx], child.flex())
            };
            if !matches!(item.height, Dimension::Auto) {
                continue;
            }
            if !child.is_width_dependent_height() {
                continue;
            }
            let content_cross = size.w;
            let cross = match item.width {
                Dimension::Px(_) | Dimension::Percent(_) => content_cross,
                _ => match align {
                    Align::Stretch => cross_avail,
                    _ => content_cross,
                },
            };
            let (_, cross) = clamp_pair(
                axis,
                item,
                main_avail,
                cross_avail,
                size.h,
                cross,
                metrics.scale(),
            );
            let width = cross.min(cross_avail);
            if !width.is_finite() {
                continue;
            }
            let Some(height) = child.height_for_width(metrics, width.max(0.0), cache) else {
                continue;
            };
            let height = clamp_axis_content(
                height,
                item.min_height,
                item.max_height,
                main_avail,
                metrics.scale(),
            );
            if adjusted_main.is_none() {
                adjusted_main = Some(if reuse {
                    measured.iter().map(|(size, _)| size.h).collect()
                } else {
                    fallback.iter().map(|size| size.h).collect()
                });
            }
            if let Some(mains) = adjusted_main.as_mut() {
                mains[idx] = height;
            }
        }

        if let Some(mains) = &adjusted_main {
            fixed_total = 0.0;
            flex_total = 0.0;
            for (idx, child) in children.iter().enumerate() {
                let item = if reuse { measured[idx].1 } else { child.flex() };
                if let Some(factor) = item.height.flex_factor() {
                    flex_total += factor;
                } else {
                    fixed_total += mains[idx];
                }
            }
        }
    }

    let gaps = if children.len() > 1 {
        gap * (children.len() - 1) as f32
    } else {
        0.0
    };
    let leftover = (main_avail - fixed_total - gaps).max(0.0);

    // **主轴分布**（justify-content）：用"已分配的主轴总长" 算剩余，
    // 再转成"起始偏移 + 额外间距"。
    // **`Justify::Start` 时 offset 与 gap_extra 均为 0** —— 与加该能力前逐像素一致。
    let n = children.len() as f32;
    let main_used = fixed_total + if flex_total > 0.0 { leftover } else { 0.0 } + gaps;
    let free = (main_avail - main_used).max(0.0);
    let free = if free.is_finite() { free } else { 0.0 };
    let (mut cursor, gap_extra) = match justify {
        Justify::Start => (0.0, 0.0),
        Justify::Center => (free * 0.5, 0.0),
        Justify::End => (free, 0.0),
        // `n == 1` 时退化为 Start（避免 0 除法）
        Justify::SpaceBetween => (0.0, if n > 1.0 { free / (n - 1.0) } else { 0.0 }),
        Justify::SpaceAround => (free / n * 0.5, free / n),
    };
    for (idx, child) in children.iter_mut().enumerate() {
        // **复用 measure 阶段的 flex 参数**（有快照时）：下面算 `main` 用的 `item`
        // 必须与上面算 `fixed_total`/`flex_total` 的那一份**同源** ——
        // 否则 `justify` 的偏移来自一次取值、几何来自另一次取值，
        // 对"`flex()` 是计算出来的"控件就会自相矛盾。
        let item = if reuse { measured[idx].1 } else { child.flex() };
        let size = size_of(idx);
        let (main_dim, cross_dim) = match axis {
            Axis::Horizontal => (item.width, item.height),
            Axis::Vertical => (item.height, item.width),
        };

        // **主轴尺寸直接取 measure 解析好的值**（`measured[idx].0`）。
        //
        // 为什么不再按 `inner`/`scale` 重算：measure 与 arrange 各算一次就会分歧 ——
        // 百分比在 measure 里按"父级给的可用空间"解析，在 arrange 里按容器实际 rect
        // 解析；容器尺寸一旦是内容驱动的（自动高度 + `Align::Center`），
        // 就会"量出 100、摆下 50"（列里留空洞）。现在**测量结果就是唯一事实**。
        let main = match main_dim.flex_factor() {
            Some(factor) if flex_total > 0.0 => leftover * factor / flex_total,
            _ => match axis {
                Axis::Horizontal => size.w,
                Axis::Vertical => size.h,
            },
        };

        // **交叉轴尺寸**：
        // * `Stretch`（默认）—— `Auto` 子项拿满交叉轴（**与加该能力前一致**）；
        // * 其余对齐 —— `Auto` 子项用自己的内容尺寸，否则 Center / End 无意义。
        let content_cross = match axis {
            Axis::Horizontal => size.h,
            Axis::Vertical => size.w,
        };
        let cross = match cross_dim {
            // 显式交叉轴尺寸同样取 measure 解析好的值（含 min/max 钳制）
            Dimension::Px(_) | Dimension::Percent(_) => content_cross,
            _ => match align {
                Align::Stretch => cross_avail,
                _ => content_cross,
            },
        };

        let cross = if cross.is_finite() { cross } else { 0.0 };
        // **min/max clamp**（默认不改变任何值）。
        // arrange 里也要用**同一个** DPI 缩放：`measured` 存的是已缩放的尺寸，
        // 若这里按未缩放的 min/max 再 clamp 一次，125% 下会被压回逻辑像素值。
        let (main, cross) = clamp_pair(
            axis,
            item,
            main_avail,
            cross_avail,
            main,
            cross,
            metrics.scale(),
        );
        let main = if axis == Axis::Vertical {
            adjusted_main
                .as_ref()
                .map(|mains| mains[idx])
                .unwrap_or(main)
        } else {
            main
        };

        // 水平 Flex 的交叉轴高度也可由宽度决定：按**最终主轴宽**回填。
        // `Stretch` 只增不减（保持“Auto 子项拿满交叉轴”的旧语义）；其余
        // 对齐方式使用回填高度。只有 `Some` 时才绕过 `cross_avail` 上限，
        // 否则保留原来“不溢出交叉轴”的行为。
        let mut backfilled_cross = false;
        let cross = if axis == Axis::Horizontal
            && matches!(item.height, Dimension::Auto)
            && main.is_finite()
            && child.is_width_dependent_height()
        {
            if let Some(height) = child.height_for_width(metrics, main.max(0.0), cache) {
                let height = clamp_axis_content(
                    height,
                    item.min_height,
                    item.max_height,
                    cross_avail,
                    metrics.scale(),
                );
                backfilled_cross = true;
                if align == Align::Stretch {
                    cross.max(height)
                } else {
                    height
                }
            } else {
                cross
            }
        } else {
            cross
        };
        let cross = if backfilled_cross {
            cross
        } else {
            cross.min(cross_avail)
        };
        // 交叉轴偏移（`Stretch` / `Start` 为 0）。
        let cross_off = match align {
            Align::Start | Align::Stretch => 0.0,
            Align::Center => ((cross_avail - cross) * 0.5).max(0.0),
            Align::End => (cross_avail - cross).max(0.0),
        };
        let child_rect = match axis {
            Axis::Horizontal => Rect::new(inner.x + cursor, inner.y + cross_off, main, cross),
            Axis::Vertical => Rect::new(inner.x + cross_off, inner.y + cursor, cross, main),
        };

        cache.stats.arranged += 1;
        child.arrange(child_rect, metrics, cache);
        // `gap_extra` 仅在 SpaceBetween / SpaceAround 下非零。
        cursor += main + gap + gap_extra;
    }
}

// ============================ 内容坐标系 ============================

/// 把内容矩形放到视口原点，再按 `offset` 平移。
///
/// 滚动容器用这个把"内容坐标"映射到"屏幕坐标"：子节点永远在
/// `[0, content_height]` 里排布，屏幕上再减去偏移，因此**不会出现
/// 1e6 像素的浮点坐标**（那是 NaN 的温床）。
pub fn content_rect(viewport: Rect, content: Size, offset: f32) -> Rect {
    let height = if content.h.is_finite() {
        content.h
    } else {
        viewport.h
    };
    let offset = if offset.is_finite() { offset } else { 0.0 };
    Rect::new(viewport.x, viewport.y - offset, viewport.w, height)
}

// ============================ Flex 容器 ============================

/// 一维弹性容器：按主轴排列子控件，支持 padding、gap 与弹性分配。
pub struct Flex {
    id: String,
    axis: Axis,
    /// **内边距基准值（DIP）**：实际值 = `padding × metrics.scale()`，见 `docs/design/dpi-policy.md`。
    padding: Edges,
    /// **旧的显式缩放值**（`.padding_scaled()` 设置的）。保留是为了兼容既有调用点：
    /// 现在 `padding()` 本身就缩放，所以这个字段只在被显式设置时覆盖 `padding`。
    scaled_padding: Option<Edges>,
    /// **逃生舱**：`.padding_fixed()` 设的物理像素值，**不随 DPI 缩放**。
    /// 典型用途：1px 描边内缩、命中阈值这类"必须恰好的像素"。
    fixed_padding: Option<Edges>,
    /// **间距基准值（DIP）**：实际值 = `gap × metrics.scale()`。
    gap: f32,
    /// 旧的显式缩放间距（`.gap_scaled()`）；语义同 `scaled_padding`。
    scaled_gap: Option<f32>,
    /// **逃生舱**：不缩放的物理像素间距。见 `fixed_padding`。
    fixed_gap: Option<f32>,
    /// **是否开启 wrap（换行）**。默认 `false` = 加该能力前的行为（单行、可溢出）。
    ///
    /// `true` 时走**独立分支**（`wrap_measure` / `wrap_arrange`），原路径逐字不动。
    wrap: bool,
    /// wrap 的**分行结果**（每行 = 子项下标列表）。
    ///
    /// **只在 `wrap == true` 时使用**；默认 `false` 时始终为空
    /// （空 `Vec` 不分配堆内存 —— 零开销）。
    /// `measure` 写入；`arrange` 在宽度不变时与它一致（宽度变了则重算，见注释）。
    wrap_lines: Vec<Vec<usize>>,
    /// wrap 的**每行高度**（= 该行子项交叉轴尺寸的最大值）。
    /// 与 `wrap_lines` 同生同死，同样默认为空。
    wrap_line_heights: Vec<f32>,
    /// 交叉轴对齐（`align-items`）。默认 `Stretch` = 加该能力前的行为。
    align_items: Align,
    /// 主轴分布（`justify-content`）。默认 `Start` = 加该能力前的行为。
    justify_content: Justify,
    background: Option<Color>,
    /// **背景圆角半径**。`0.0`（默认）= 直角，
    /// 与加该字段前的行为**逐像素相同**。
    radius: f32,
    /// **描边**：`(color, width)`。`None`（默认）= 不描边。
    border: Option<(Color, f32)>,
    children: Vec<Box<dyn Widget>>,
    rect: Rect,
    item: FlexItem,
    /// 自身 id 的缓存键（构造时算一次，`measure` 不再碰字符串）。
    key: u64,
    /// `measure` 阶段算出的子节点尺寸与 flex 参数，`arrange` 直接复用。
    ///
    /// 为什么缓存：arrange 若回查 `LayoutCache`，每个子节点都要重算一次 id 哈希；
    /// 若重新调 `child.flex()`，又是一次虚调用。两者在 10k 节点上是主要开销。
    measured: Vec<(Size, FlexItem)>,
    /// 本次 measure 是否发现子项高度依赖宽度，供父容器第二遍布局继续向上传播。
    width_dependent_height: bool,
    /// `measure` 算出的**自然内容盒**（不含 padding）。
    ///
    /// `Percent` 在 measure 时按父级可用空间解析，解析结果会参与容器自身的
    /// 自然尺寸。若父容器最终分配的 rect 与这个自然尺寸不同，arrange 必须
    /// 按最终 rect 重新解析百分比，否则"父容器变大/变小、百分比子项不变"。
    measured_inner: Size,
    /// 纵向 wrap 在 measure 时使用的主轴（高度）上限。
    ///
    /// `height_for_width` 仍需要同一个上限重算列分组；无界时为 `INFINITY`。
    wrap_main_limit: f32,
}

impl Flex {
    /// 按主轴方向创建。
    pub fn new(id: impl Into<String>, axis: Axis) -> Self {
        let id = id.into();
        let key = id_key(&id);
        Self {
            id,
            key,
            axis,
            padding: Edges::ZERO,
            scaled_padding: None,
            fixed_padding: None,
            gap: 0.0,
            scaled_gap: None,
            fixed_gap: None,
            wrap: false,
            wrap_lines: Vec::new(),
            wrap_line_heights: Vec::new(),
            align_items: Align::Stretch,
            justify_content: Justify::Start,
            background: None,
            radius: 0.0,
            border: None,
            children: Vec::new(),
            rect: Rect::ZERO,
            item: FlexItem::default(),
            measured: Vec::new(),
            width_dependent_height: false,
            measured_inner: Size::ZERO,
            wrap_main_limit: f32::INFINITY,
        }
    }

    /// 水平排列（从左到右）。
    pub fn row(id: impl Into<String>) -> Self {
        Self::new(id, Axis::Horizontal)
    }

    /// 垂直排列（从上到下）。
    pub fn column(id: impl Into<String>) -> Self {
        Self::new(id, Axis::Vertical)
    }

    /// 设置内边距；子控件可用空间相应减少。
    ///
    /// **量的单位是 DIP**：实际值 = `padding × metrics.scale()`
    /// （DPI 策略见 `docs/design/dpi-policy.md`）。这正是 Windows 应用的行为——
    /// 125% 缩放下留白和字号一起放大。若确实需要"不缩放的物理像素"
    /// （1px 描边内缩、命中阈值），用 [`Flex::padding_fixed`]。
    ///
    /// 与 [`Flex::padding_scaled`] **互斥**：后设置者生效。
    pub fn padding(mut self, padding: Edges) -> Self {
        self.padding = padding;
        self.scaled_padding = None;
        self.fixed_padding = None;
        self
    }

    /// 设置**不随 DPI 缩放的**内边距（物理像素）。
    ///
    /// 用途：那些"必须恰好是 n 个物理像素"的场合——1px 描边内缩、命中区域阈值。
    /// 普通留白**不要**用它，否则 125% 下会比周围控件明显偏窄。
    pub fn padding_fixed(mut self, padding: Edges) -> Self {
        self.fixed_padding = Some(padding);
        // **三个 setter 之间必须两两互斥**：`padding_for` 里 fixed 优先，
        // 若这里不清 `scaled_padding`，`.padding_scaled(8).padding_fixed(6)`
        // 之外的顺序（`.padding_fixed(6).padding_scaled(8)`）会让"后设置者生效"失效。
        self.scaled_padding = None;
        self.padding = Edges::ZERO;
        self
    }

    /// 设置子控件之间的间距。
    ///
    /// **量的单位是 DIP**：实际值 = `gap × metrics.scale()`；
    /// 需要不缩放的物理像素时用 [`Flex::gap_fixed`]。
    ///
    /// 与 [`Flex::gap_scaled`] **互斥**：后设置者生效。
    pub fn gap(mut self, gap: f32) -> Self {
        self.gap = gap;
        self.scaled_gap = None;
        self.fixed_gap = None;
        self
    }

    /// 设置**不随 DPI 缩放的**间距（物理像素）。见 [`Flex::padding_fixed`]。
    pub fn gap_fixed(mut self, gap: f32) -> Self {
        self.fixed_gap = Some(gap);
        self.scaled_gap = None;
        self.gap = 0.0;
        self
    }

    /// 设置**按 DPI 缩放的间距**：实际值 = `base × metrics.scale()`。
    ///
    /// **已冗余**：`gap()` 现在默认就是按 DPI 缩放。保留是为了不让既有调用点失效。
    pub fn gap_scaled(mut self, base: f32) -> Self {
        self.scaled_gap = Some(base);
        self.fixed_gap = None;
        self
    }

    /// 设置**按 DPI 缩放的内边距**：每一边实际值 = `base.边 × metrics.scale()`。
    ///
    /// **已冗余**：`padding()` 现在默认就是按 DPI 缩放。保留仅为兼容。
    pub fn padding_scaled(mut self, base: Edges) -> Self {
        self.scaled_padding = Some(base);
        self.fixed_padding = None;
        self
    }

    /// **实际内边距**。
    ///
    /// DPI 策略（见 `docs/design/dpi-policy.md`）：`padding()` 的量是 **DIP**，
    /// 实际值 = `base × metrics.scale()`；需要"就是不缩放的物理像素"（1px 描边、
    /// 命中阈值之类）时用 `padding_fixed()`。
    fn padding_for(&self, scale: f32) -> Edges {
        if let Some(fixed) = self.fixed_padding {
            return fixed;
        }
        let base = self.scaled_padding.unwrap_or(self.padding);
        Edges {
            left: base.left * scale,
            top: base.top * scale,
            right: base.right * scale,
            bottom: base.bottom * scale,
        }
    }

    /// **开启换行**（`flex-wrap: wrap`）。默认不开启。
    ///
    /// 返回：自身。副作用：无。
    /// **开启后走独立分支**，原（单行）路径逐字不动。
    pub fn wrap(mut self, enabled: bool) -> Self {
        self.wrap = enabled;
        self
    }

    /// **实际间距**：`gap()` 是 DIP，实际值 = `base × scale`；
    /// `gap_fixed()` 则不缩放。
    fn gap_for(&self, scale: f32) -> f32 {
        if let Some(fixed) = self.fixed_gap {
            return fixed;
        }
        self.scaled_gap.unwrap_or(self.gap) * scale
    }

    /// **按容器主轴可用宽度分行**（纯函数，不碰 `self`）。
    ///
    /// 返回：`(lines, heights, main_total, cross_total)`。
    /// * `lines`：每行的子项下标；
    /// * `heights`：每行高度 = 该行子项**交叉轴尺寸的最大值**；
    /// * `main_total`：全部行中**最宽那行**的主轴长度；
    /// * `cross_total`：`Σ行高 + gap × (行数 - 1)`。
    ///
    /// **`Dimension::Flex` 子项不吃剩余空间**：分行需要“先知道每个子项宽”，
    /// 而 flex 因子的宽度取决于同行其他子项 —— **互相依赖**。
    /// 因此 wrap 模式下 flex 因子被**忽略**，按内容尺寸分行（已写入文档）。
    fn wrap_lines_of(
        axis: Axis,
        measured: &[(Size, FlexItem)],
        main_max: f32,
        gap: f32,
    ) -> (Vec<Vec<usize>>, Vec<f32>, f32, f32) {
        let mut lines: Vec<Vec<usize>> = Vec::new();
        let mut heights: Vec<f32> = Vec::new();
        let mut cur: Vec<usize> = Vec::new();
        let mut cur_main = 0.0f32;
        let mut cur_cross = 0.0f32;
        let mut max_main = 0.0f32;

        for (i, (size, _item)) in measured.iter().enumerate() {
            let (m, c) = match axis {
                Axis::Horizontal => (size.w, size.h),
                Axis::Vertical => (size.h, size.w),
            };
            // 行内已有子项时才需要 gap；换行后重新从 0 累加。
            let extra = if cur.is_empty() { 0.0 } else { gap };
            if !cur.is_empty() && cur_main + extra + m > main_max {
                max_main = max_main.max(cur_main);
                lines.push(std::mem::take(&mut cur));
                heights.push(cur_cross);
                cur_main = 0.0;
                cur_cross = 0.0;
            }
            cur_main += if cur.is_empty() { m } else { gap + m };
            cur_cross = cur_cross.max(c);
            cur.push(i);
        }
        if !cur.is_empty() {
            max_main = max_main.max(cur_main);
            lines.push(cur);
            heights.push(cur_cross);
        }
        let cross_total =
            heights.iter().sum::<f32>() + gap * (heights.len().saturating_sub(1)) as f32;
        (lines, heights, max_main, cross_total)
    }

    /// 横向 wrap 按**最终行内宽度**回填行高。
    ///
    /// 只处理横向换行：行分组只取决于主轴宽度，回填高度不会反过来改变分行，
    /// 因此一次扫描即可。纵向 wrap 由 [`Flex::solve_wrap_layout`] 迭代求解。
    #[allow(clippy::too_many_arguments)]
    fn backfill_wrap_line_heights(
        axis: Axis,
        align: Align,
        main_max: f32,
        children: &mut [Box<dyn Widget>],
        measured: &mut [(Size, FlexItem)],
        lines: &[Vec<usize>],
        heights: &mut [f32],
        metrics: &dyn TextMetrics,
        cache: &mut LayoutCache,
    ) -> (bool, bool) {
        if axis != Axis::Horizontal {
            debug_assert!(
                false,
                "vertical wrap must be solved by Flex::solve_wrap_layout"
            );
            return (false, false);
        }
        let scale = metrics.scale();
        let mut changed = false;
        let mut saw_width_dependent = false;
        for (line, indices) in lines.iter().enumerate() {
            let mut line_h = 0.0f32;
            for &idx in indices {
                let (size, item) = measured[idx];
                let mut cross = size.h;
                if matches!(item.height, Dimension::Auto)
                    && children[idx].is_width_dependent_height()
                {
                    let width = clamp_axis(size.w, item.min_width, item.max_width, main_max, scale);
                    if width.is_finite() {
                        if let Some(height) =
                            children[idx].height_for_width(metrics, width.max(0.0), cache)
                        {
                            saw_width_dependent = true;
                            cross = clamp_axis_content(
                                height,
                                item.min_height,
                                item.max_height,
                                heights.get(line).copied().unwrap_or(0.0),
                                scale,
                            );
                            if measured[idx].0.h != cross {
                                measured[idx].0.h = cross;
                                changed = true;
                            }
                        }
                    }
                }
                line_h = line_h.max(cross);
            }
            if let Some(slot) = heights.get_mut(line) {
                if *slot != line_h {
                    *slot = line_h;
                    changed = true;
                }
            }
        }
        let _ = align;
        (changed, saw_width_dependent)
    }

    /// 解 wrap 布局：返回 `(分行, 每行交叉尺寸, 主轴总长, 交叉轴总长, 是否宽度相关)`。
    ///
    /// 横向 wrap 的分组只取决于主轴宽度，回填行高不会反过来改变分组，一次
    /// 扫描即可。纵向 wrap 的列宽会决定列内文本高度，而子项高度又决定下一列
    /// 从哪里开始 —— 必须迭代到"分组与列宽都稳定"；用 8 次上限防止病态输入
    /// 震荡，未收敛时返回最后一次结果（仍然无 NaN / 无负尺寸）。
    #[allow(clippy::too_many_arguments)]
    fn solve_wrap_layout(
        &mut self,
        main_max: f32,
        gap: f32,
        metrics: &dyn TextMetrics,
        cache: &mut LayoutCache,
    ) -> (Vec<Vec<usize>>, Vec<f32>, f32, f32, bool) {
        let (lines, mut heights, main_total, mut cross_total) =
            Self::wrap_lines_of(self.axis, &self.measured, main_max, gap);

        if self.axis == Axis::Horizontal {
            let (changed, width_dependent) = Self::backfill_wrap_line_heights(
                self.axis,
                self.align_items,
                main_max,
                &mut self.children,
                &mut self.measured,
                &lines,
                &mut heights,
                metrics,
                cache,
            );
            if changed {
                cross_total =
                    heights.iter().sum::<f32>() + gap * heights.len().saturating_sub(1) as f32;
            }
            return (lines, heights, main_total, cross_total, width_dependent);
        }

        let scale = metrics.scale();
        let mut lines = lines;
        let mut width_dependent = false;
        for _ in 0..8 {
            let mut heights_changed = false;
            for (line, indices) in lines.iter().enumerate() {
                let column_width = heights.get(line).copied().unwrap_or(0.0);
                if !column_width.is_finite() {
                    continue;
                }
                for &idx in indices {
                    let (size, item) = self.measured[idx];
                    if !matches!(item.height, Dimension::Auto)
                        || !self.children[idx].is_width_dependent_height()
                    {
                        continue;
                    }
                    let width = if matches!(item.width, Dimension::Auto)
                        && self.align_items == Align::Stretch
                    {
                        column_width
                    } else {
                        clamp_axis(size.w, item.min_width, item.max_width, column_width, scale)
                    };
                    if width.is_finite() {
                        if let Some(height) =
                            self.children[idx].height_for_width(metrics, width.max(0.0), cache)
                        {
                            width_dependent = true;
                            let height = clamp_axis_content(
                                height,
                                item.min_height,
                                item.max_height,
                                main_max,
                                scale,
                            );
                            if (self.measured[idx].0.h - height).abs() > 0.01 {
                                self.measured[idx].0.h = height;
                                heights_changed = true;
                            }
                        }
                    }
                }
            }

            let (next_lines, next_heights, next_main_total, next_cross_total) =
                Self::wrap_lines_of(self.axis, &self.measured, main_max, gap);
            let stable = !heights_changed
                && lines == next_lines
                && heights.len() == next_heights.len()
                && heights
                    .iter()
                    .zip(next_heights.iter())
                    .all(|(a, b)| (a - b).abs() <= 0.01);
            lines = next_lines;
            heights = next_heights;
            let main_total = next_main_total;
            cross_total = next_cross_total;
            if stable {
                return (lines, heights, main_total, cross_total, width_dependent);
            }
        }

        let (lines, heights, main_total, cross_total) =
            Self::wrap_lines_of(self.axis, &self.measured, main_max, gap);
        (lines, heights, main_total, cross_total, width_dependent)
    }

    /// 用上一次 `measure` 的缓存直接计算给定宽度下的内容高度。
    ///
    /// 这里**不**调用 `LayoutCache::measure(self)`：否则父容器的第二遍布局会
    /// 以不同约束重测整棵子树，破坏“每次布局每节点最多 measure 一次”的契约。
    /// 控件自身的 `measured` 已包含子项尺寸，第二遍只需要按最终宽度询问
    /// `height_for_width`。
    fn measured_height_for_width(
        &mut self,
        width: f32,
        metrics: &dyn TextMetrics,
        cache: &mut LayoutCache,
    ) -> Option<f32> {
        if !width.is_finite() {
            return None;
        }
        let scale = metrics.scale();
        let padding = self.padding_for(scale);
        let gap = self.gap_for(scale);
        let inner_w = (width.max(0.0) - padding.horizontal()).max(0.0);
        // 最终宽度已知：先把百分比宽度按它重解析，再询问子项
        // `height_for_width`。高度基数此刻仍是未知量，百分比高度保持
        // measure 结果，不能拿一个猜测值重排。
        if !size_approx_eq(
            Size::new(inner_w, self.measured_inner.h),
            self.measured_inner,
        ) {
            rebase_percent_sizes(
                &mut self.measured,
                Size::new(inner_w, self.measured_inner.h),
                scale,
                true,
                false,
            );
            self.measured_inner.w = inner_w;
        }

        if self.wrap {
            if self.axis == Axis::Vertical {
                // 纵向 wrap 的可用高度在 measure 时已确定；最终宽度只影响
                // 列内文本的回填高度，不影响"按高度换列"的上限。迭代求解
                // 会把列宽 → 文本高度 → 分组的变化收敛掉。
                let (_lines, _heights, main_total, _cross_total, width_dependent) =
                    self.solve_wrap_layout(self.wrap_main_limit, gap, metrics, cache);
                if width_dependent {
                    self.width_dependent_height = true;
                }
                let height = padding.vertical() + main_total;
                return height.is_finite().then_some(height.max(0.0));
            }
            let (lines, mut heights, _main_total, _cross_total) =
                Self::wrap_lines_of(self.axis, &self.measured, inner_w, gap);
            let mut measured = self.measured.clone();
            let _ = Self::backfill_wrap_line_heights(
                self.axis,
                self.align_items,
                inner_w,
                &mut self.children,
                &mut measured,
                &lines,
                &mut heights,
                metrics,
                cache,
            );
            let height = padding.vertical()
                + heights.iter().sum::<f32>()
                + gap * heights.len().saturating_sub(1) as f32;
            return height.is_finite().then_some(height.max(0.0));
        }

        let gaps = gap * self.children.len().saturating_sub(1) as f32;
        let height = match self.axis {
            Axis::Horizontal => {
                let mut fixed_total = 0.0f32;
                let mut flex_total = 0.0f32;
                for (size, item) in &self.measured {
                    if let Some(factor) = item.width.flex_factor() {
                        flex_total += factor;
                    } else {
                        fixed_total += size.w;
                    }
                }
                let leftover = (inner_w - fixed_total - gaps).max(0.0);
                let mut cross_max = 0.0f32;
                for (idx, child) in self.children.iter_mut().enumerate() {
                    let (size, item) = self.measured[idx];
                    let main = match item.width.flex_factor() {
                        Some(factor) if flex_total > 0.0 => leftover * factor / flex_total,
                        _ => size.w,
                    };
                    let (main, _) = clamp_pair(
                        Axis::Horizontal,
                        item,
                        inner_w,
                        f32::INFINITY,
                        main,
                        size.h,
                        scale,
                    );
                    let mut cross = size.h;
                    if matches!(item.height, Dimension::Auto) && child.is_width_dependent_height() {
                        if let Some(value) = child.height_for_width(metrics, main.max(0.0), cache) {
                            cross = clamp_axis_content(
                                value,
                                item.min_height,
                                item.max_height,
                                f32::INFINITY,
                                scale,
                            );
                        }
                    }
                    cross_max = cross_max.max(cross);
                }
                padding.vertical() + cross_max
            }
            Axis::Vertical => {
                let mut main_total = 0.0f32;
                for (idx, child) in self.children.iter_mut().enumerate() {
                    let (size, item) = self.measured[idx];
                    let width = if matches!(item.width, Dimension::Auto)
                        && self.align_items == Align::Stretch
                    {
                        inner_w
                    } else {
                        size.w
                    };
                    let width = clamp_axis(width, item.min_width, item.max_width, inner_w, scale);
                    let mut main = size.h;
                    if matches!(item.height, Dimension::Auto) && child.is_width_dependent_height() {
                        if let Some(value) = child.height_for_width(metrics, width.max(0.0), cache)
                        {
                            main = clamp_axis_content(
                                value,
                                item.min_height,
                                item.max_height,
                                f32::INFINITY,
                                scale,
                            );
                        }
                    }
                    main_total += main;
                }
                padding.vertical() + main_total + gaps
            }
        };
        height.is_finite().then_some(height.max(0.0))
    }

    /// **wrap 的 measure**：按 `constraints.max` 得到的可用宽分行，报**总主轴×总交叉轴**。
    ///
    /// 注意：这里的分行基于 **measure 宽度**；`wrap_arrange` 会用**实际宽度**
    /// 重算 —— 两者不同时，**以 arrange 为准**（与 CSS 一致）。
    fn wrap_measure(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        cache: &mut LayoutCache,
    ) -> Size {
        let scale = metrics.scale();
        let padding = self.padding_for(scale);
        let gap = self.gap_for(scale);
        let inner_max = Size::new(
            if constraints.is_unbounded(Axis::Horizontal) {
                f32::INFINITY
            } else {
                (constraints.max.w - padding.horizontal()).max(0.0)
            },
            if constraints.is_unbounded(Axis::Vertical) {
                f32::INFINITY
            } else {
                (constraints.max.h - padding.vertical()).max(0.0)
            },
        );
        let main_max = match self.axis {
            Axis::Horizontal => inner_max.w,
            Axis::Vertical => inner_max.h,
        };

        self.measured.clear();
        for child in self.children.iter_mut() {
            let item = child.flex();
            let content = cache.measure(child.as_mut(), metrics, Constraints::loose(inner_max));
            let size = resolve_item_size(self.axis, item, inner_max, content, scale);
            self.measured.push((size, item));
        }

        let (lines, heights, main_total, cross_total, width_dependent) =
            self.solve_wrap_layout(main_max, gap, metrics, cache);
        self.width_dependent_height = width_dependent;
        self.wrap_main_limit = main_max;
        self.wrap_lines = lines;
        self.wrap_line_heights = heights;
        self.measured_inner = match self.axis {
            Axis::Horizontal => Size::new(main_total, cross_total),
            Axis::Vertical => Size::new(cross_total, main_total),
        };

        match self.axis {
            Axis::Horizontal => constraints.constrain(Size::new(
                main_total + padding.horizontal(),
                cross_total + padding.vertical(),
            )),
            Axis::Vertical => constraints.constrain(Size::new(
                cross_total + padding.horizontal(),
                main_total + padding.vertical(),
            )),
        }
    }

    /// **wrap 的 arrange**：用**实际可用宽重算分行**，每行用现有
    /// [`flex_arrange_with`] 摆放——因此 `align` / `justify` 在行内**自然生效**，无需重写。
    fn wrap_arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
        let scale = metrics.scale();
        let padding = self.padding_for(scale);
        let gap = self.gap_for(scale);
        let inner = rect.inset(padding);
        let main_max = match self.axis {
            Axis::Horizontal => inner.w,
            Axis::Vertical => inner.h,
        };

        let (lines, heights, _main_total, _cross_total, width_dependent) =
            self.solve_wrap_layout(main_max, gap, metrics, cache);
        if width_dependent {
            self.width_dependent_height = true;
        }

        // arrange 宽度与 measure 不同时分行数可以变化；**以 arrange 为准**。
        // 这里不能断言行数相等：resize 正是合法的分行变化场景。

        // 把最新分行写回字段：下次同宽 measure 若命中缓存，这里保持与 arrange 一致。
        let line_ranges: Vec<(usize, usize, f32)> = lines
            .iter()
            .zip(heights.iter())
            .map(|(l, h)| {
                let start = *l.first().unwrap_or(&0);
                let end = *l.last().unwrap_or(&0) + 1;
                (start, end, *h)
            })
            .collect();
        self.wrap_lines = lines;
        self.wrap_line_heights = heights;

        // 逐行摆放：拆分借用（children 需 &​mut，measured 需 &）。
        let Self {
            children,
            measured,
            align_items,
            justify_content,
            ..
        } = self;
        let mut cursor = match self.axis {
            Axis::Horizontal => inner.y,
            Axis::Vertical => inner.x,
        };
        for (start, end, h) in line_ranges {
            let sub = match self.axis {
                // 横向 wrap：每一行是一条水平带。
                Axis::Horizontal => Rect::new(inner.x, cursor, inner.w, h),
                // 纵向 wrap：每一列是一条竖带。
                Axis::Vertical => Rect::new(cursor, inner.y, h, inner.h),
            };
            // **行内必须忽略 flex 因子**：分行时按内容宽算的行数，
            // 若排列时又让 flex 子项吃剩余空间，它会溢出本行（与文档不符）。
            // 做法：把 flex 维度换成 `Px(实测尺寸)` 的临时副本，**不改 `flex_arrange_with`**。
            let line_measured: Vec<(Size, FlexItem)> = measured[start..end]
                .iter()
                .map(|(size, item)| {
                    let main_flex = match self.axis {
                        Axis::Horizontal => item.width.flex_factor(),
                        Axis::Vertical => item.height.flex_factor(),
                    };
                    let mut item = *item;
                    if main_flex.is_some() {
                        let px = match self.axis {
                            Axis::Horizontal => size.w,
                            Axis::Vertical => size.h,
                        };
                        match self.axis {
                            Axis::Horizontal => item.width = crate::Dimension::Px(px),
                            Axis::Vertical => item.height = crate::Dimension::Px(px),
                        }
                    }
                    (*size, item)
                })
                .collect();
            flex_arrange_with(
                self.axis,
                Edges::ZERO,
                gap,
                *align_items,
                *justify_content,
                &mut children[start..end],
                sub,
                metrics,
                cache,
                &line_measured,
            );
            cursor += h + gap;
        }
    }

    /// 设置**交叉轴对齐**（`align-items`）。
    ///
    /// 默认 `Align::Stretch`（Auto 子项拿满交叉轴）。
    pub fn align(mut self, align: Align) -> Self {
        self.align_items = align;
        self
    }

    /// 设置**主轴分布**（`justify-content`）。
    ///
    /// 默认 `Justify::Start`（从起点紧排）。
    pub fn justify(mut self, justify: Justify) -> Self {
        self.justify_content = justify;
        self
    }

    /// 设置背景色；`None` 时不画，避免不必要的填充。
    pub fn background(mut self, color: Color) -> Self {
        self.background = Some(color);
        self
    }

    /// 设置**背景圆角半径**（逻辑像素）。`0.0` = 直角（默认）。
    pub fn radius(mut self, radius: f32) -> Self {
        self.radius = radius.max(0.0);
        self
    }

    /// 设置**描边**（颜色 + 宽度）；默认不描边。
    pub fn border(mut self, color: Color, width: f32) -> Self {
        self.border = Some((color, width.max(0.0)));
        self
    }

    /// 设置自己在父容器里的尺寸约束。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }

    /// 追加子控件并返回自身（链式构造）。
    pub fn push(mut self, child: Box<dyn Widget>) -> Self {
        self.children.push(child);
        self
    }

    /// 追加子控件（就地修改，用于动态增删）。
    pub fn push_boxed(&mut self, child: Box<dyn Widget>) {
        self.children.push(child);
    }
}

impl Widget for Flex {
    fn id(&self) -> &str {
        &self.id
    }

    fn cache_key(&self) -> Option<u64> {
        Some(self.key)
    }

    fn role(&self) -> Role {
        Role::PANEL
    }

    fn flex(&self) -> FlexItem {
        self.item
    }

    fn children(&self) -> &[Box<dyn Widget>] {
        &self.children
    }

    fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
        Some(&mut self.children)
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        cache: &mut LayoutCache,
    ) -> Size {
        // **wrap 走独立分支**；下面的原路径逐字未动（默认 `wrap == false`）。
        if self.wrap {
            return self.wrap_measure(metrics, constraints, cache);
        }
        let (size, width_dependent) = flex_measure_into_with_align_flag(
            self.axis,
            self.padding_for(metrics.scale()),
            self.gap_for(metrics.scale()),
            self.align_items,
            &mut self.children,
            metrics,
            constraints,
            cache,
            &mut self.measured,
        );
        self.width_dependent_height = width_dependent;
        self.measured_inner =
            natural_inner_size(self.axis, &self.measured, self.gap_for(metrics.scale()));
        size
    }

    fn measure_intrinsic(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        cache: &mut LayoutCache,
    ) -> Size {
        // intrinsic 只查询尺寸；measure 会把计算结果写进 arrange 复用的字段。
        // 先把正式快照移出，查询完成后再原样恢复，避免 clone 整组 Vec。
        let measured = std::mem::take(&mut self.measured);
        let measured_inner = self.measured_inner;
        let width_dependent_height = self.width_dependent_height;
        let wrap_main_limit = self.wrap_main_limit;
        let wrap_lines = std::mem::take(&mut self.wrap_lines);
        let wrap_line_heights = std::mem::take(&mut self.wrap_line_heights);

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.measure(metrics, constraints, cache)
        }));

        self.measured = measured;
        self.measured_inner = measured_inner;
        self.width_dependent_height = width_dependent_height;
        self.wrap_main_limit = wrap_main_limit;
        self.wrap_lines = wrap_lines;
        self.wrap_line_heights = wrap_line_heights;
        match result {
            Ok(size) => size,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
        self.rect = rect;
        let scale = metrics.scale();
        let inner = rect.inset(self.padding_for(scale));
        // `Percent` 在 measure 时按父级给的可用空间解析；父容器最终分配的
        // rect 不同（拉伸、收缩或 wrap 重排）时，必须以**最终内容盒**为基数
        // 重解析。若最终 rect 恰好等于自然尺寸，保留 measure 结果 —— 这样
        // "自动高度容器 + 百分比子项撑起自身"的既有语义不会被改掉。
        if !size_approx_eq(inner.size(), self.measured_inner) {
            rebase_percent_sizes(&mut self.measured, inner.size(), scale, true, true);
            self.measured_inner = inner.size();
        }
        if self.wrap && self.axis == Axis::Vertical {
            self.wrap_main_limit = inner.h;
        }
        // **wrap 走独立分支**；原路径逐字未动。
        if self.wrap {
            self.wrap_arrange(rect, metrics, cache);
            return;
        }
        flex_arrange_with(
            self.axis,
            self.padding_for(metrics.scale()),
            self.gap_for(metrics.scale()),
            self.align_items,
            self.justify_content,
            &mut self.children,
            rect,
            metrics,
            cache,
            &self.measured,
        );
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

    fn padding(&self) -> Edges {
        self.padding
    }

    fn event(&mut self, _ctx: &mut EventCtx, _event: &UiEvent) -> EventResult {
        EventResult::Ignored
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        // 回退路径保持与加 radius/border 之前**逐像素相同**：
        // radius == 0 且 border == None 时走 `fill_rect`（不走 SDF）。
        let plain = self.radius <= 0.0 && self.border.is_none();
        if let Some(bg) = self.background {
            if plain {
                ctx.fill_rect(self.rect, bg);
            } else {
                ctx.fill_round_rect(self.rect, bg, self.radius);
            }
        }
        if let Some((color, width)) = self.border {
            if width > 0.0 {
                ctx.stroke_round_rect(self.rect, color, width, self.radius);
            }
        }
    }

    fn semantics(&self) -> Semantics {
        Semantics::default().exposed(true)
    }
}

// ============================ 布局入口 ============================

/// 布局入口。
///
/// 根节点约束与版本都没变、且无脏标记时，整次布局跳过（O(1)）。
pub fn layout_tree(
    root: &mut dyn Widget,
    viewport: Size,
    metrics: &dyn TextMetrics,
    cache: &mut LayoutCache,
) -> LayoutStats {
    cache.begin_layout();
    // **清掉可能残留的祖先栈**：`measure` 里 push/pop 成对出现，但控件 panic 会跳过
    // pop，栈里留下半条祖先链。下一次布局若不清理，`parents` 会被写成"上一个崩溃
    // 那轮的祖先"，脏传播随之错乱 —— 这是"panic 之后还能继续用"的最低要求。
    cache.stack.clear();

    let tight = Constraints::tight(viewport);
    let identity = MetricIdentity::from_metrics(metrics);
    if cache.is_fresh(root.id(), tight, root.layout_version(), identity) {
        cache.stats.skipped = true;
        return cache.stats;
    }

    let _ = cache.measure(root, metrics, tight);
    cache.stats.arranged += 1;
    root.arrange(Rect::from_size(viewport), metrics, cache);

    cache.finish_layout();
    cache.stats
}
/// 叠放容器：所有子节点拿到**同一个矩形**。
///
/// 浮层（Menu/Dialog）需要一个"全屏宿主"，否则它们的 rect 会被父容器的
/// flex 槽位限制住，既盖不住全屏，也无法用几何判断"点在外面"。
pub struct Stack {
    id: String,
    children: Vec<Box<dyn Widget>>,
    rect: Rect,
    item: FlexItem,
    /// 自身 id 的缓存键（构造时算一次）。
    key: u64,
}

impl Stack {
    /// 创建一个单子节点容器（用于把任意控件塞进需要容器的位置）。
    pub fn new(id: impl Into<String>) -> Self {
        let id: String = id.into();
        let key = id_key(&id);
        Self {
            id,
            key,
            children: Vec::new(),
            rect: Rect::ZERO,
            item: FlexItem::default(),
        }
    }

    /// 设置唯一子节点。
    pub fn push(mut self, child: Box<dyn Widget>) -> Self {
        self.children.push(child);
        self
    }

    /// 设置自己在父容器里的尺寸约束。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }
}

impl Widget for Stack {
    fn id(&self) -> &str {
        &self.id
    }

    fn cache_key(&self) -> Option<u64> {
        Some(self.key)
    }
    fn role(&self) -> Role {
        Role::PANEL
    }
    fn flex(&self) -> FlexItem {
        self.item
    }
    fn children(&self) -> &[Box<dyn Widget>] {
        &self.children
    }
    fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
        Some(&mut self.children)
    }
    fn measure(&mut self, m: &dyn TextMetrics, c: Constraints, cache: &mut LayoutCache) -> Size {
        let mut content_w = 0.0f32;
        let mut content_h = 0.0f32;
        for child in self.children.iter_mut() {
            let s = cache.measure(child.as_mut(), m, c);
            content_w = content_w.max(s.w);
            content_h = content_h.max(s.h);
        }
        // **有界时仍然"填满"**（叠放容器的语义：所有子节点拿同一个矩形，历来如此），
        // 但**无界时回退到内容**：旧实现直接 `c.constrain(c.max)`，而无界轴的
        // `c.max = ∞` 会被 `Constraints::constrain` 归零 ——
        // 于是放进滚动容器里的 `Stack` 报高度 0，滚不动（内容明明有高度）。
        let w = if c.max.w.is_finite() {
            c.max.w
        } else {
            content_w
        };
        let h = if c.max.h.is_finite() {
            c.max.h
        } else {
            content_h
        };
        c.constrain(Size::new(w, h))
    }
    fn arrange(&mut self, rect: Rect, m: &dyn TextMetrics, cache: &mut LayoutCache) {
        self.rect = rect;
        for child in self.children.iter_mut() {
            child.arrange(rect, m, cache);
        }
    }
    fn rect(&self) -> Rect {
        self.rect
    }
    fn event(&mut self, _ctx: &mut EventCtx, _event: &UiEvent) -> EventResult {
        EventResult::Ignored
    }
    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    fn semantics(&self) -> Semantics {
        Semantics::default().exposed(true)
    }
}

// ============================ align / justify 单测 ============================

#[cfg(test)]
mod align_justify_tests {
    use super::*;
    use crate::widget::{Constraints, Widget};
    use crate::{Size, TextStyle};

    /// 固定尺寸的标记子控件（只用于断言 rect）。
    struct Box1 {
        id: &'static str,
        size: Size,
        rect: Rect,
        item: FlexItem,
    }

    impl Box1 {
        fn new(id: &'static str, w: f32, h: f32) -> Self {
            Self {
                id,
                size: Size::new(w, h),
                rect: Rect::ZERO,
                item: FlexItem::default(),
            }
        }
        fn with_item(mut self, item: FlexItem) -> Self {
            self.item = item;
            self
        }
    }

    impl Widget for Box1 {
        fn id(&self) -> &str {
            self.id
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
        fn flex(&self) -> FlexItem {
            self.item
        }
        fn event(&mut self, _c: &mut EventCtx, _e: &UiEvent) -> EventResult {
            EventResult::Ignored
        }
        fn children(&self) -> &[Box<dyn Widget>] {
            &[]
        }
        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
        fn semantics(&self) -> Semantics {
            Semantics::default()
        }
    }

    struct HeightByWidth {
        id: &'static str,
        measured: Size,
        item: FlexItem,
        rect: Rect,
        seen_width: Option<f32>,
    }

    impl HeightByWidth {
        fn new(id: &'static str, measured: Size) -> Self {
            Self {
                id,
                measured,
                item: FlexItem::default(),
                rect: Rect::ZERO,
                seen_width: None,
            }
        }
    }

    impl Widget for HeightByWidth {
        fn id(&self) -> &str {
            self.id
        }

        fn measure(
            &mut self,
            _m: &dyn TextMetrics,
            c: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            c.constrain(self.measured)
        }

        fn height_for_width(
            &mut self,
            _m: &dyn TextMetrics,
            width: f32,
            _cache: &mut LayoutCache,
        ) -> Option<f32> {
            self.seen_width = Some(width);
            Some(if width <= 100.0 { 60.0 } else { 20.0 })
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

        fn flex(&self) -> FlexItem {
            self.item
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    struct Dummy;
    impl TextMetrics for Dummy {
        fn measure_text(&self, text: &str, _s: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }
        fn line_height(&self, _s: &TextStyle) -> f32 {
            16.0
        }
        fn scale(&self) -> f32 {
            1.0
        }
    }

    /// 布一次局，返回每个子件的 rect。
    fn layout(flex: &mut Flex, w: f32, h: f32) -> Vec<Rect> {
        let mut cache = LayoutCache::new();
        let m = Dummy;
        let _ = cache.measure(flex, &m, Constraints::tight(Size::new(w, h)));
        flex.arrange(Rect::from_size(Size::new(w, h)), &m, &mut cache);
        let mut out = Vec::new();
        walk(flex, &mut out);
        out
    }

    fn walk(node: &mut dyn Widget, out: &mut Vec<Rect>) {
        for c in node.children_mut().unwrap_or(&mut Vec::new()).iter_mut() {
            out.push(c.rect());
            walk(c.as_mut(), out);
        }
    }

    #[test]
    fn align_center_offsets_each_child() {
        // 容器 100 高，子件高 10 / 20 / 30（Auto 高度 = 内容）
        let mut flex = Flex::row("row")
            .align(Align::Center)
            .push(Box::new(Box1::new("a", 10.0, 10.0)))
            .push(Box::new(Box1::new("b", 10.0, 20.0)))
            .push(Box::new(Box1::new("c", 10.0, 30.0)));
        let rects = layout(&mut flex, 100.0, 100.0);
        assert_eq!(rects[0].y, 45.0, "高 10 居中 → y=45");
        assert_eq!(rects[1].y, 40.0, "高 20 居中 → y=40");
        assert_eq!(rects[2].y, 35.0, "高 30 居中 → y=35");
        // 居中时子件不被拉伸：高度保持内容值
        assert_eq!(rects[0].h, 10.0);
        assert_eq!(rects[2].h, 30.0);
    }

    #[test]
    fn align_stretch_keeps_old_behaviour() {
        // 默认 Stretch：Auto 高度子件拿满交叉轴（= 加能力前行为）
        let mut flex = Flex::row("row")
            .push(Box::new(Box1::new("a", 10.0, 10.0)))
            .push(Box::new(Box1::new("b", 10.0, 20.0)));
        let rects = layout(&mut flex, 100.0, 100.0);
        assert_eq!(rects[0].y, 0.0);
        assert_eq!(rects[0].h, 100.0, "Stretch: 交叉轴拉满");
        assert_eq!(rects[1].x, 10.0, "主轴从起点紧排");
    }

    #[test]
    fn justify_space_between_spreads_free_space() {
        // 3 个 20 宽子件在 100 宽内：剩余 40 → 间隔各 +20
        let mut flex = Flex::row("row")
            .justify(Justify::SpaceBetween)
            .push(Box::new(Box1::new("a", 20.0, 10.0)))
            .push(Box::new(Box1::new("b", 20.0, 10.0)))
            .push(Box::new(Box1::new("c", 20.0, 10.0)));
        let rects = layout(&mut flex, 100.0, 100.0);
        assert_eq!(rects[0].x, 0.0);
        assert_eq!(rects[1].x, 40.0, "20 + gap(0) + extra(20)");
        assert_eq!(rects[2].x, 80.0);
    }

    #[test]
    fn justify_space_around_puts_half_gap_at_ends() {
        // 2 个 20 宽子件在 100 宽内：剩余 60 → 每份 30，两侧各 15
        let mut flex = Flex::row("row")
            .justify(Justify::SpaceAround)
            .push(Box::new(Box1::new("a", 20.0, 10.0)))
            .push(Box::new(Box1::new("b", 20.0, 10.0)));
        let rects = layout(&mut flex, 100.0, 100.0);
        assert_eq!(rects[0].x, 15.0, "首端留半份间距");
        assert_eq!(rects[1].x, 65.0, "15 + 20 + 30");
    }

    #[test]
    fn align_center_with_justify_center_centers_child() {
        let mut flex = Flex::row("row")
            .align(Align::Center)
            .justify(Justify::Center)
            .push(Box::new(Box1::new("only", 20.0, 20.0)));
        let rects = layout(&mut flex, 100.0, 100.0);
        assert_eq!(rects[0].x, 40.0);
        assert_eq!(rects[0].y, 40.0);
    }
    #[test]
    fn min_width_applies() {
        // 内容宽 20 但 min_width = 100 → 实际 100
        let mut flex = Flex::row("row").push(Box::new(
            Box1::new("a", 20.0, 10.0).with_item(FlexItem::width(20.0).min_width(100.0)),
        ));
        let rects = layout(&mut flex, 300.0, 100.0);
        assert_eq!(rects[0].w, 100.0, "min_width 应把 20 抬到 100");
    }

    #[test]
    fn max_width_applies() {
        // 内容宽 200 但 max_width = 80 → 实际 80
        let mut flex = Flex::row("row").push(Box::new(
            Box1::new("a", 200.0, 10.0).with_item(FlexItem::width(200.0).max_width(80.0)),
        ));
        let rects = layout(&mut flex, 300.0, 100.0);
        assert_eq!(rects[0].w, 80.0, "max_width 应把 200 压到 80");
    }

    #[test]
    fn min_larger_than_available_degrades_to_available() {
        // 容器只有 50，下界 100 → **退化为可用空间 50**（不溢出）
        let mut flex = Flex::row("row").push(Box::new(
            Box1::new("a", 20.0, 10.0).with_item(FlexItem::width(20.0).min_width(100.0)),
        ));
        let rects = layout(&mut flex, 50.0, 100.0);
        assert_eq!(
            rects[0].w, 50.0,
            "min > 可用空间时应 clamp 到可用空间（不溢出父容器）"
        );
    }

    #[test]
    fn default_min_max_does_not_change_layout() {
        // 默认 NO_LIMITS：布局与不设 min/max 时一致
        let mut flex = Flex::row("row")
            .push(Box::new(Box1::new("a", 30.0, 10.0)))
            .push(Box::new(Box1::new("b", 40.0, 10.0)));
        let rects = layout(&mut flex, 200.0, 100.0);
        assert_eq!(rects[0].w, 30.0);
        assert_eq!(rects[1].w, 40.0);
        assert_eq!(rects[1].x, 30.0);
    }

    #[test]
    fn horizontal_flex_backfills_height_for_final_width() {
        let mut item = HeightByWidth::new("wrapped", Size::new(80.0, 10.0));
        item.item = FlexItem::width(80.0);
        let mut flex = Flex::row("row").align(Align::Start).push(Box::new(item));

        let rects = layout(&mut flex, 200.0, 30.0);
        assert_eq!(rects[0].w, 80.0, "主轴宽度来自最终 flex 分配");
        assert_eq!(
            rects[0].h, 60.0,
            "高度应按最终宽度回填，不能被 30px 容器高截断"
        );
    }

    #[test]
    fn vertical_flex_backfill_moves_following_children_without_overlap() {
        let mut flex = Flex::column("col")
            .push(Box::new(HeightByWidth::new(
                "wrapped",
                Size::new(100.0, 10.0),
            )))
            .push(Box::new(Box1::new("tail", 100.0, 10.0)));

        let rects = layout(&mut flex, 100.0, 100.0);
        assert_eq!(rects[0].h, 60.0, "自动高度应使用最终宽度回填");
        assert_eq!(rects[1].y, 60.0, "后续子项必须从回填后的高度开始");
        assert_eq!(rects[1].h, 10.0);
        assert!(
            rects[0].bottom() <= rects[1].y,
            "回填后不得与后续子项重叠：{rects:?}"
        );
    }

    #[test]
    fn vertical_stretch_respects_max_width_when_backfilling() {
        let mut child = HeightByWidth::new("wrapped", Size::new(200.0, 10.0));
        child.item = FlexItem::default().max_width(50.0);
        let mut flex = Flex::column("col").push(Box::new(child));

        let mut cache = LayoutCache::new();
        let measured = cache.measure(
            &mut flex,
            &Dummy,
            Constraints::loose(Size::new(200.0, 1000.0)),
        );
        assert_eq!(
            measured.h, 60.0,
            "measure 必须按 max_width 后的 50px 宽度回填"
        );

        flex.arrange(Rect::from_size(Size::new(200.0, 60.0)), &Dummy, &mut cache);
        let child_rect = flex.children()[0].rect();
        assert_eq!(child_rect.w, 50.0);
        assert_eq!(child_rect.h, 60.0);
    }

    #[test]
    fn nested_flex_propagates_width_dependent_height() {
        let inner = Flex::column("inner").push(Box::new(HeightByWidth::new(
            "wrapped",
            Size::new(100.0, 10.0),
        )));
        let mut outer = Flex::column("outer")
            .push(Box::new(inner))
            .push(Box::new(Box1::new("tail", 100.0, 10.0)));

        let rects = layout(&mut outer, 100.0, 100.0);
        assert_eq!(rects[0].h, 60.0, "内层 Flex 应向上传播回填后的高度");
        assert_eq!(rects[1].h, 60.0, "内层子项高度仍需按最终宽度回填");
        assert_eq!(
            rects[2].y, 60.0,
            "外层后续子项必须避开内层回填后的高度：{rects:?}"
        );
    }

    #[test]
    fn nested_flex_height_backfill_does_not_remeasure_subtree() {
        let inner = Flex::column("inner").push(Box::new(HeightByWidth::new(
            "wrapped",
            Size::new(100.0, 10.0),
        )));
        let mut outer = Flex::column("outer")
            .push(Box::new(inner))
            .push(Box::new(Box1::new("tail", 100.0, 10.0)));

        let mut cache = LayoutCache::new();
        let _ = cache.measure(
            &mut outer,
            &Dummy,
            Constraints::loose(Size::new(100.0, 1000.0)),
        );
        assert_eq!(
            cache.stats().measured,
            4,
            "outer/inner/wrapped/tail 各只应 measure 一次"
        );
        outer.arrange(Rect::from_size(Size::new(100.0, 100.0)), &Dummy, &mut cache);
        assert_eq!(
            cache.stats().measured,
            4,
            "arrange 的第二遍回填不得重新 measure 子树"
        );
    }
}

#[cfg(test)]
mod gap_scaled_tests {
    use super::*;
    use crate::widget::Constraints;
    use crate::{Size, TextStyle};

    /// 按固定字号回报 `scale` 的 mock metrics（仅测试用）。
    struct ScaledMetrics(f32);
    impl TextMetrics for ScaledMetrics {
        fn measure_text(&self, text: &str, _s: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }
        fn line_height(&self, _s: &TextStyle) -> f32 {
            16.0
        }
        fn scale(&self) -> f32 {
            self.0
        }
    }

    /// 固定尺寸的子控件（只用于断言 rect）。
    struct Box1 {
        id: &'static str,
        size: Size,
        rect: Rect,
        item: FlexItem,
    }
    impl Box1 {
        fn new(id: &'static str, w: f32, h: f32) -> Self {
            Self {
                id,
                size: Size::new(w, h),
                rect: Rect::ZERO,
                item: FlexItem::default(),
            }
        }
    }
    impl Widget for Box1 {
        fn id(&self) -> &str {
            self.id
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
        fn flex(&self) -> FlexItem {
            self.item
        }
        fn event(&mut self, _c: &mut EventCtx, _e: &UiEvent) -> EventResult {
            EventResult::Ignored
        }
        fn children(&self) -> &[Box<dyn Widget>] {
            &[]
        }
        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
        fn semantics(&self) -> Semantics {
            Semantics::default()
        }
    }

    fn layout_with(flex: &mut Flex, scale: f32) -> Vec<Rect> {
        let mut cache = LayoutCache::new();
        let m = ScaledMetrics(scale);
        let _ = cache.measure(flex, &m, Constraints::tight(Size::new(200.0, 100.0)));
        flex.arrange(Rect::from_size(Size::new(200.0, 100.0)), &m, &mut cache);
        let mut out = Vec::new();
        for c in flex.children_mut().unwrap_or(&mut Vec::new()).iter_mut() {
            out.push(c.rect());
        }
        out
    }

    fn three_boxes(gap_fixed: Option<f32>, gap_scaled: Option<f32>) -> Flex {
        let mut f = Flex::row("row");
        if let Some(g) = gap_fixed {
            f = f.gap(g);
        }
        if let Some(g) = gap_scaled {
            f = f.gap_scaled(g);
        }
        f.push(Box::new(Box1::new("a", 20.0, 10.0)))
            .push(Box::new(Box1::new("b", 20.0, 10.0)))
            .push(Box::new(Box1::new("c", 20.0, 10.0)))
    }

    #[test]
    fn gap_scaled_at_scale_one_equals_gap() {
        let mut fixed = three_boxes(Some(8.0), None);
        let mut scaled = three_boxes(None, Some(8.0));
        let rf = layout_with(&mut fixed, 1.0);
        let rs = layout_with(&mut scaled, 1.0);
        assert_eq!(rf, rs, "scale=1.0 时 gap_scaled(8) 必须等价于 gap(8)");
    }

    #[test]
    fn gap_scaled_follows_scale() {
        let mut scaled = three_boxes(None, Some(8.0));
        let rs = layout_with(&mut scaled, 1.25);
        // 20 + (20*1.25=10) -> 第二个子项 x = 20 + 10 = 30
        assert_eq!(rs[1].x, 30.0, "125% 下间距应为 8*1.25=10（而非 8）");
        assert_eq!(rs[2].x, 60.0);
    }

    #[test]
    fn padding_scaled_follows_scale() {
        let mut f = Flex::column("col")
            .padding_scaled(Edges::all(8.0))
            .push(Box::new(Box1::new("a", 20.0, 10.0)));
        let r = layout_with(&mut f, 1.25);
        assert_eq!(r[0].x, 10.0, "左内边距应 8*1.25=10");
        assert_eq!(r[0].y, 10.0, "上内边距应 8*1.25=10");
    }
}

#[cfg(test)]
mod wrap_tests {
    use super::*;
    use crate::widget::{Constraints, Widget};
    use crate::{Size, TextStyle};

    /// 测试用 metrics：固定字宽/行高，`scale = 1.0`。无字段（免未读字段告警）。
    struct Fixed;
    impl TextMetrics for Fixed {
        fn measure_text(&self, t: &str, _s: &TextStyle) -> Size {
            Size::new(t.chars().count() as f32 * 8.0, 16.0)
        }
        fn line_height(&self, _s: &TextStyle) -> f32 {
            16.0
        }
        fn scale(&self) -> f32 {
            1.0
        }
    }

    struct Box1 {
        id: &'static str,
        size: Size,
        rect: Rect,
        item: FlexItem,
    }
    impl Box1 {
        fn new(id: &'static str, w: f32, h: f32) -> Self {
            Self {
                id,
                size: Size::new(w, h),
                rect: Rect::ZERO,
                item: FlexItem::default(),
            }
        }
    }
    impl Widget for Box1 {
        fn id(&self) -> &str {
            self.id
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
        fn flex(&self) -> FlexItem {
            self.item
        }
        fn event(&mut self, _c: &mut EventCtx, _e: &UiEvent) -> EventResult {
            EventResult::Ignored
        }
        fn children(&self) -> &[Box<dyn Widget>] {
            &[]
        }
        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
        fn semantics(&self) -> Semantics {
            Semantics::default()
        }
    }

    struct HeightByWidth1 {
        id: &'static str,
        size: Size,
        rect: Rect,
    }

    impl Widget for HeightByWidth1 {
        fn id(&self) -> &str {
            self.id
        }

        fn measure(
            &mut self,
            _m: &dyn TextMetrics,
            c: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            c.constrain(self.size)
        }

        fn height_for_width(
            &mut self,
            _m: &dyn TextMetrics,
            width: f32,
            _cache: &mut LayoutCache,
        ) -> Option<f32> {
            Some(if width <= 50.0 { 60.0 } else { 20.0 })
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

    /// 布一次局，返回 (measure 得到的尺寸, 子项 rects)。
    fn layout(flex: &mut Flex, w: f32, h: f32) -> (Size, Vec<Rect>) {
        let mut cache = LayoutCache::new();
        let m = Fixed;
        let size = cache.measure(flex, &m, Constraints::tight(Size::new(w, h)));
        flex.arrange(Rect::from_size(Size::new(w, h)), &m, &mut cache);
        let mut out = Vec::new();
        for c in flex.children_mut().unwrap_or(&mut Vec::new()).iter_mut() {
            out.push(c.rect());
        }
        (size, out)
    }

    #[test]
    fn default_no_wrap_still_overflows() {
        // 3 × 20px 子项在 50px 宽内：**默认不换行 → 单行、总宽 60 溢出**。
        let mut f = Flex::row("r")
            .push(Box::new(Box1::new("a", 20.0, 10.0)))
            .push(Box::new(Box1::new("b", 20.0, 10.0)))
            .push(Box::new(Box1::new("c", 20.0, 10.0)));
        let (_size, rects) = layout(&mut f, 50.0, 100.0);
        // 三个子项 y 相同 = 单行
        assert_eq!(rects[0].y, rects[1].y, "默认应单行");
        assert_eq!(rects[1].y, rects[2].y, "默认应单行");
        // 第三个子项越过 50px 宽度 → 溢出（与改前一致）
        assert!(rects[2].right() > 50.0, "默认应允许溢出：{rects:?}");
    }

    #[test]
    fn wrap_breaks_into_multiple_lines() {
        // 3 × 20px 在 50px 内 + wrap → 2+1 两行
        let mut f = Flex::row("r")
            .wrap(true)
            .push(Box::new(Box1::new("a", 20.0, 10.0)))
            .push(Box::new(Box1::new("b", 20.0, 10.0)))
            .push(Box::new(Box1::new("c", 20.0, 10.0)));
        let (_size, rects) = layout(&mut f, 50.0, 100.0);
        assert_eq!(rects[0].y, rects[1].y, "第一行放 a,b");
        assert!(rects[2].y > rects[1].y, "第二行放 c：{rects:?}");
        assert_eq!(rects[2].x, 0.0, "新行从左侧重新开始");
    }

    #[test]
    fn wrap_line_height_is_max_of_row() {
        // 一行内 10px 与 20px 子项 → 行高 = 20（第二行的 y 应 = 20）
        // 宽 15 × 2 = 30 刚好放进 30 宽的第一行（a、b），c 落第二行。
        let mut f = Flex::row("r")
            .wrap(true)
            .push(Box::new(Box1::new("a", 15.0, 10.0)))
            .push(Box::new(Box1::new("b", 15.0, 20.0)))
            .push(Box::new(Box1::new("c", 15.0, 10.0)));
        let (_size, rects) = layout(&mut f, 30.0, 100.0);
        assert_eq!(rects[0].y, rects[1].y, "a、b 应在同一行：{rects:?}");
        assert_eq!(rects[2].y, 20.0, "行高应取该行最大子项高 20：{rects:?}");
    }

    #[test]
    fn wrap_empty_children_no_panic() {
        let mut f = Flex::row("r").wrap(true);
        let (size, rects) = layout(&mut f, 50.0, 100.0);
        assert!(rects.is_empty(), "空子项集不应有 rect");
        assert!(
            size.w.is_finite() && size.h.is_finite(),
            "尺寸必须有限：{size:?}"
        );
        // 分行结果应为空（无行可排）。
        assert!(f.wrap_lines.is_empty(), "空子项集不五有分行结果");
    }

    /// **回归**：wrap + `Dimension::Flex` 子项时，行内不得溢出。
    ///
    /// 修复前：`measure` 忽略 flex 因子（按内容宽分行），但 `arrange` 的
    /// `flex_arrange_with` 仍让 flex 子项吃"本行剩余空间" → 子项右边界超出容器宽。
    #[test]
    fn wrap_with_flex_child_does_not_overflow() {
        let mut flex_child = Box1::new("f", 20.0, 10.0);
        flex_child.item.width = crate::Dimension::Flex(1.0);
        let mut f = Flex::row("r")
            .wrap(true)
            .push(Box::new(Box1::new("a", 20.0, 10.0)))
            .push(Box::new(flex_child))
            .push(Box::new(Box1::new("c", 20.0, 10.0)));
        let (_size, rects) = layout(&mut f, 50.0, 100.0);
        for (i, r) in rects.iter().enumerate() {
            assert!(
                r.right() <= 50.0 + 0.01,
                "子项 {i} 溢出容器：right={} rect={r:?}",
                r.right()
            );
        }
    }

    #[test]
    fn wrap_backfills_line_height_before_next_line() {
        let mut f = Flex::row("r")
            .wrap(true)
            .align(Align::Start)
            .push(Box::new(HeightByWidth1 {
                id: "wrapped",
                size: Size::new(50.0, 10.0),
                rect: Rect::ZERO,
            }))
            .push(Box::new(Box1::new("same-line", 10.0, 10.0)))
            .push(Box::new(Box1::new("next-line", 50.0, 10.0)));

        let (_size, rects) = layout(&mut f, 100.0, 200.0);
        assert_eq!(rects[0].h, 60.0, "首行应按回填高度撑开：{rects:?}");
        assert_eq!(rects[1].y, 0.0, "同行子项仍从行首开始");
        assert_eq!(rects[2].y, 60.0, "下一行必须位于回填后的行高之下");
        assert!(rects[0].bottom() <= rects[2].y, "行与行不得重叠：{rects:?}");
    }

    /// **回归**：wrap + `Align::Center` 时行内子项在行高内居中对齐。
    #[test]
    fn wrap_line_aligns_children_with_center() {
        let mut f = Flex::row("r")
            .wrap(true)
            .align(Align::Center)
            .push(Box::new(Box1::new("a", 15.0, 10.0)))
            .push(Box::new(Box1::new("b", 15.0, 20.0)))
            .push(Box::new(Box1::new("c", 15.0, 10.0)));
        let (_size, rects) = layout(&mut f, 30.0, 100.0);
        // 第一行高 = 20（a:10, b:20）→ a 居中后 y = (20-10)/2 = 5
        assert_eq!(rects[0].y, 5.0, "a 应在行内垂直居中：{rects:?}");
        assert_eq!(rects[1].y, 0.0, "b 撑满行高：{rects:?}");
    }

    /// **回归**：最终 rect 与 measure 自然尺寸不同时，百分比必须按最终
    /// 内容盒重解析，不能把 measure 时（父级更小/更大）的像素值带进布局。
    #[test]
    fn percent_rebases_to_final_content_box() {
        let mut child = Box1::new("p", 10.0, 4.0);
        child.item.height = crate::Dimension::Percent(50.0);
        let mut f = Flex::column("c").push(Box::new(child));
        let mut cache = LayoutCache::new();

        let measured = cache.measure(&mut f, &Fixed, Constraints::loose(Size::new(100.0, 100.0)));
        assert_eq!((measured.w, measured.h), (10.0, 50.0));

        f.arrange(Rect::new(0.0, 0.0, 100.0, 200.0), &Fixed, &mut cache);
        let rect = f.children()[0].rect();
        assert_eq!(rect.h, 100.0, "200 高的最终容器里 50% 应为 100：{rect:?}");
    }

    /// **回归**：横向 wrap 的百分比宽度在 arrange 最终宽度下重算，
    /// 分行也要使用重算后的宽度。
    #[test]
    fn wrap_percent_width_rebases_and_regroups() {
        let mut percent_child = Box1::new("a", 10.0, 10.0);
        percent_child.item.width = crate::Dimension::Percent(50.0);
        let mut second = Box1::new("b", 10.0, 10.0);
        second.item.width = crate::Dimension::Percent(50.0);
        let mut f = Flex::row("r")
            .wrap(true)
            .push(Box::new(percent_child))
            .push(Box::new(second));
        let mut cache = LayoutCache::new();

        let measured = cache.measure(&mut f, &Fixed, Constraints::loose(Size::new(100.0, 100.0)));
        assert_eq!((measured.w, measured.h), (100.0, 10.0));

        f.arrange(Rect::new(0.0, 0.0, 200.0, 100.0), &Fixed, &mut cache);
        let rects: Vec<Rect> = f.children().iter().map(|c| c.rect()).collect();
        assert_eq!(rects[0].w, 100.0, "200 宽容器里 50% 应为 100：{rects:?}");
        assert_eq!(rects[1].w, 100.0, "200 宽容器里 50% 应为 100：{rects:?}");
        assert_eq!(rects[0].y, rects[1].y, "两项应重新放回同一行：{rects:?}");
    }

    /// **回归**：纵向 wrap 的列宽会改变文本高度，进而改变换列位置。
    /// 必须迭代到分组稳定，不能让后一列与前一列重叠。
    #[test]
    fn vertical_wrap_reflows_after_width_dependent_height() {
        let mut f = Flex::column("c")
            .wrap(true)
            .push(Box::new(HeightByWidth1 {
                id: "a",
                size: Size::new(10.0, 10.0),
                rect: Rect::ZERO,
            }))
            .push(Box::new(Box1::new("b", 50.0, 50.0)));
        let mut cache = LayoutCache::new();

        let measured = cache.measure(&mut f, &Fixed, Constraints::loose(Size::new(100.0, 100.0)));
        assert_eq!(
            (measured.w, measured.h),
            (60.0, 60.0),
            "a 在 10px 列宽下回填为 60 高，b 应被挤到第二列"
        );

        let height = f
            .height_for_width(&Fixed, 100.0, &mut cache)
            .expect("纵向 wrap 应能按最终宽度回填高度");
        assert_eq!(height, 60.0);

        f.arrange(Rect::new(0.0, 0.0, 100.0, 100.0), &Fixed, &mut cache);
        let a = f.children()[0].rect();
        let b = f.children()[1].rect();
        assert_eq!(a.y, 0.0, "a 应在第一列起点：{a:?}");
        assert_eq!(b.y, 0.0, "b 应在第二列起点：{b:?}");
        assert!(
            b.x >= a.right() - 0.01,
            "第二列不得压在第一列上：a={a:?} b={b:?}"
        );
    }

    /// **回归**：`Stack` 在**无界**轴上必须报内容尺寸，不能报 0。
    ///
    /// 旧实现 `c.constrain(c.max)` 在无界轴（`max = ∞`）会被 `Constraints::constrain`
    /// 归零 —— 放进滚动容器的 `Stack` 高度报 0，于是"滚不动"（内容明明有高度）。
    #[test]
    fn stack_reports_content_on_unbounded_axis() {
        use crate::Axis2;

        let mut stack = Stack::new("s").push(Box::new(Box1::new("a", 10.0, 20.0)));
        let mut cache = LayoutCache::new();
        let m = Fixed;
        // 竖直方向无界（滚动容器内部就是这么量的）
        let c = Constraints {
            min: Size::ZERO,
            max: Size::new(100.0, f32::INFINITY),
            unbounded: Axis2::V,
        };
        let size = cache.measure(&mut stack, &m, c);
        assert_eq!(
            (size.w, size.h),
            (100.0, 20.0),
            "有界轴填满（100），无界轴回退内容（20）"
        );
    }

    /// 有界时 `Stack` 仍然"填满"（保持既有语义，别把叠放容器改成内容自适应）。
    #[test]
    fn stack_still_fills_bounded_constraints() {
        let mut stack = Stack::new("s2").push(Box::new(Box1::new("a", 10.0, 20.0)));
        let mut cache = LayoutCache::new();
        let size = cache.measure(
            &mut stack,
            &Fixed,
            Constraints::loose(Size::new(100.0, 80.0)),
        );
        assert_eq!((size.w, size.h), (100.0, 80.0), "有界时填满父级");
    }
}

#[cfg(test)]
mod metric_identity_tests {
    use super::*;
    use crate::{EventCtx, EventResult, Rect, RenderCtx, Size, TextStyle};
    use std::cell::Cell;
    use std::rc::Rc;

    struct MetricMetrics {
        scale: Cell<f32>,
        font_revision: Cell<u64>,
        font_generation: Cell<Option<FontGeneration>>,
    }

    impl MetricMetrics {
        fn new(scale: f32, font_revision: u64) -> Self {
            Self {
                scale: Cell::new(scale),
                font_revision: Cell::new(font_revision),
                font_generation: Cell::new(None),
            }
        }

        fn set_scale(&self, scale: f32) {
            self.scale.set(scale);
        }

        fn set_font_revision(&self, font_revision: u64) {
            self.font_revision.set(font_revision);
        }

        fn set_font_generation(&self, generation: FontGeneration) {
            self.font_generation.set(Some(generation));
        }
    }

    impl TextMetrics for MetricMetrics {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            let scale = self.scale.get();
            let revision = self.font_revision.get() as f32;
            Size::new(
                text.chars().count() as f32 * 8.0 * scale,
                16.0 * scale + revision,
            )
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0 * self.scale.get() + self.font_revision.get() as f32
        }

        fn scale(&self) -> f32 {
            self.scale.get()
        }

        fn font_revision(&self) -> u64 {
            self.font_revision.get()
        }

        fn font_generation(&self) -> FontGeneration {
            self.font_generation
                .get()
                .unwrap_or_else(|| FontGeneration::legacy(self.font_revision.get()))
        }
    }

    struct MetricProbe {
        id: &'static str,
        measured: Rc<Cell<u32>>,
        version: u64,
        rect: Rect,
    }

    impl MetricProbe {
        fn new(id: &'static str, measured: Rc<Cell<u32>>) -> Self {
            Self {
                id,
                measured,
                version: 0,
                rect: Rect::ZERO,
            }
        }

        fn set_version(&mut self, version: u64) {
            self.version = version;
        }
    }

    impl Widget for MetricProbe {
        fn id(&self) -> &str {
            self.id
        }

        fn layout_version(&self) -> u64 {
            self.version
        }

        fn measure(
            &mut self,
            metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            self.measured.set(self.measured.get() + 1);
            let scale = metrics.scale();
            let revision = metrics.font_revision() as f32;
            constraints.constrain(Size::new(100.0 * scale, 10.0 + revision * 7.0))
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

        fn semantics(&self) -> Semantics {
            Semantics::default()
        }
    }

    struct MetricContainer {
        id: &'static str,
        children: Vec<Box<dyn Widget>>,
        rect: Rect,
    }

    impl MetricContainer {
        fn new(id: &'static str, children: Vec<Box<dyn Widget>>) -> Self {
            Self {
                id,
                children,
                rect: Rect::ZERO,
            }
        }
    }

    impl Widget for MetricContainer {
        fn id(&self) -> &str {
            self.id
        }

        fn measure(
            &mut self,
            metrics: &dyn TextMetrics,
            constraints: Constraints,
            cache: &mut LayoutCache,
        ) -> Size {
            for child in &mut self.children {
                let _ = cache.measure(child.as_mut(), metrics, Constraints::loose(constraints.max));
            }
            constraints.constrain(constraints.max)
        }

        fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
            self.rect = rect;
            let mut y = rect.y;
            for child in &mut self.children {
                let size = cache.size_for_arrange(
                    child.as_mut(),
                    metrics,
                    Constraints::loose(rect.size()),
                );
                child.arrange(Rect::new(rect.x, y, size.w, size.h), metrics, cache);
                y += size.h;
            }
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn children(&self) -> &[Box<dyn Widget>] {
            &self.children
        }

        fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
            Some(&mut self.children)
        }

        fn event(&mut self, _ctx: &mut EventCtx, _event: &UiEvent) -> EventResult {
            EventResult::Ignored
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn semantics(&self) -> Semantics {
            Semantics::default()
        }
    }

    fn loose() -> Constraints {
        Constraints::loose(Size::new(400.0, 300.0))
    }

    #[test]
    fn t1_scale_change_remeasures_with_new_size() {
        let measured = Rc::new(Cell::new(0));
        let mut probe = MetricProbe::new("probe-scale", measured.clone());
        let mut cache = LayoutCache::new();
        let metrics = MetricMetrics::new(1.0, 0);

        let first = cache.measure(&mut probe, &metrics, loose());
        assert_eq!(first, Size::new(100.0, 10.0));
        assert_eq!(measured.get(), 1);

        metrics.set_scale(1.25);
        let second = cache.measure(&mut probe, &metrics, loose());
        assert_eq!(second, Size::new(125.0, 10.0));
        assert_eq!(measured.get(), 2, "scale bit 变化必须重新 measure");
    }

    #[test]
    fn t2_font_revision_change_remeasures_with_new_size() {
        let measured = Rc::new(Cell::new(0));
        let mut probe = MetricProbe::new("probe-revision", measured.clone());
        let mut cache = LayoutCache::new();
        let metrics = MetricMetrics::new(1.0, 0);

        let first = cache.measure(&mut probe, &metrics, loose());
        assert_eq!(first, Size::new(100.0, 10.0));
        assert_eq!(measured.get(), 1);

        metrics.set_font_revision(1);
        let second = cache.measure(&mut probe, &metrics, loose());
        assert_eq!(second, Size::new(100.0, 17.0));
        assert_eq!(measured.get(), 2, "font_revision 变化必须重新 measure");
    }

    #[test]
    fn t2b_font_generation_remisses_even_when_legacy_revision_is_equal() {
        let measured = Rc::new(Cell::new(0));
        let mut probe = MetricProbe::new("probe-generation", measured.clone());
        let mut cache = LayoutCache::new();
        let metrics = MetricMetrics::new(1.0, 1);
        metrics.set_font_generation(FontGeneration::from_parts(7, 1).expect("valid generation"));

        let _ = cache.measure(&mut probe, &metrics, loose());
        assert_eq!(measured.get(), 1);

        metrics.set_font_generation(FontGeneration::from_parts(8, 1).expect("valid generation"));
        let _ = cache.measure(&mut probe, &metrics, loose());
        assert_eq!(
            measured.get(),
            2,
            "相同 revision 的不同 FontContext 必须导致布局缓存 miss"
        );

        metrics.set_font_generation(FontGeneration::from_parts(8, 2).expect("valid generation"));
        let _ = cache.measure(&mut probe, &metrics, loose());
        assert_eq!(
            measured.get(),
            3,
            "同 context 的 revision 变化也必须导致布局缓存 miss"
        );
    }

    #[test]
    fn t3_identical_identity_hits_without_remeasure() {
        let measured = Rc::new(Cell::new(0));
        let mut probe = MetricProbe::new("probe-hit", measured.clone());
        let mut cache = LayoutCache::new();
        let metrics = MetricMetrics::new(1.0, 3);

        let first = cache.measure(&mut probe, &metrics, loose());
        let second = cache.measure(&mut probe, &metrics, loose());
        assert_eq!(first, second);
        assert_eq!(measured.get(), 1, "身份全同必须命中且不得重复 measure");
    }

    #[test]
    fn t3b_explicit_clear_forces_remeasure_for_legacy_backend_replacement() {
        let measured = Rc::new(Cell::new(0));
        let mut probe = MetricProbe::new("probe-clear", measured.clone());
        let mut cache = LayoutCache::new();
        let metrics = MetricMetrics::new(1.0, 3);

        let _ = cache.measure(&mut probe, &metrics, loose());
        assert_eq!(measured.get(), 1);
        cache.clear();
        let _ = cache.measure(&mut probe, &metrics, loose());
        assert_eq!(
            measured.get(),
            2,
            "legacy backend 替换路径显式清理后，相同 identity 也必须重新 measure"
        );
    }

    #[test]
    fn t4_dirty_propagation_does_not_remeasure_sibling() {
        let left_measured = Rc::new(Cell::new(0));
        let right_measured = Rc::new(Cell::new(0));
        let mut root = MetricContainer::new(
            "dirty-root",
            vec![
                Box::new(MetricProbe::new("left", left_measured.clone())),
                Box::new(MetricProbe::new("right", right_measured.clone())),
            ],
        );
        let metrics = MetricMetrics::new(1.0, 0);
        let mut cache = LayoutCache::new();
        let viewport = Size::new(400.0, 300.0);

        let first = layout_tree(&mut root, viewport, &metrics, &mut cache);
        assert!(!first.skipped);
        assert_eq!((left_measured.get(), right_measured.get()), (1, 1));

        cache.mark_dirty("left");
        let second = layout_tree(&mut root, viewport, &metrics, &mut cache);
        assert!(!second.skipped);
        assert_eq!(second.measured, 2, "只应重测根和脏子节点");
        assert_eq!(left_measured.get(), 2);
        assert_eq!(right_measured.get(), 1, "未标脏的兄弟子树必须命中");
    }

    #[test]
    fn t4_font_revision_is_global_and_conservatively_remisses_all() {
        let left_measured = Rc::new(Cell::new(0));
        let right_measured = Rc::new(Cell::new(0));
        let mut root = MetricContainer::new(
            "revision-root",
            vec![
                Box::new(MetricProbe::new("left-global", left_measured.clone())),
                Box::new(MetricProbe::new("right-global", right_measured.clone())),
            ],
        );
        let metrics = MetricMetrics::new(1.0, 0);
        let mut cache = LayoutCache::new();
        let viewport = Size::new(400.0, 300.0);

        let first = layout_tree(&mut root, viewport, &metrics, &mut cache);
        assert!(!first.skipped);
        assert_eq!((left_measured.get(), right_measured.get()), (1, 1));

        // font_revision 是全局字体引擎代次。当前架构没有可安全使用的 per-entry
        // 字体来源键，因此这里故意记录“全局 revision 变化使所有相关条目保守 miss”，
        // 不把该行为描述成已做局部化失效。
        metrics.set_font_revision(1);
        let second = layout_tree(&mut root, viewport, &metrics, &mut cache);
        assert!(!second.skipped);
        assert_eq!(second.measured, 3, "根与两个子节点都会保守重测");
        assert_eq!(left_measured.get(), 2);
        assert_eq!(right_measured.get(), 2);
    }

    #[test]
    fn t5_scale_and_revision_change_together() {
        let measured = Rc::new(Cell::new(0));
        let mut probe = MetricProbe::new("probe-combined", measured.clone());
        let mut cache = LayoutCache::new();
        let metrics = MetricMetrics::new(1.0, 0);

        let first = cache.measure(&mut probe, &metrics, loose());
        assert_eq!(first, Size::new(100.0, 10.0));

        metrics.set_scale(1.25);
        metrics.set_font_revision(1);
        let second = cache.measure(&mut probe, &metrics, loose());
        assert_eq!(second, Size::new(125.0, 17.0));
        assert_eq!(measured.get(), 2);
    }

    #[test]
    fn t6_layout_tree_root_fast_path_uses_metric_identity() {
        let measured = Rc::new(Cell::new(0));
        let mut root = MetricContainer::new(
            "fast-path-root",
            vec![Box::new(MetricProbe::new(
                "fast-path-child",
                measured.clone(),
            ))],
        );
        let metrics = MetricMetrics::new(1.0, 0);
        let mut cache = LayoutCache::new();
        let viewport = Size::new(400.0, 300.0);

        let first = layout_tree(&mut root, viewport, &metrics, &mut cache);
        assert!(!first.skipped);
        assert_eq!(root.children()[0].rect().size(), Size::new(100.0, 10.0));

        metrics.set_scale(1.25);
        let second = layout_tree(&mut root, viewport, &metrics, &mut cache);
        assert!(!second.skipped, "根 fast path 必须感知 scale 变化");
        assert_eq!(root.children()[0].rect().size(), Size::new(125.0, 10.0));

        let third = layout_tree(&mut root, viewport, &metrics, &mut cache);
        assert!(third.skipped, "相同身份再次布局必须可跳过");
        assert_eq!(root.children()[0].rect().size(), Size::new(125.0, 10.0));

        metrics.set_font_revision(1);
        let fourth = layout_tree(&mut root, viewport, &metrics, &mut cache);
        assert!(!fourth.skipped, "根 fast path 必须感知 font_revision 变化");
        assert_eq!(root.children()[0].rect().size(), Size::new(125.0, 17.0));

        let fifth = layout_tree(&mut root, viewport, &metrics, &mut cache);
        assert!(fifth.skipped, "新身份稳定后不得永久脏化");
        assert_eq!(measured.get(), 3);
    }

    #[test]
    fn t7_size_for_arrange_checks_identity_version_and_dirty() {
        let measured = Rc::new(Cell::new(0));
        let mut probe = MetricProbe::new("arrange-probe", measured.clone());
        let mut cache = LayoutCache::new();
        let metrics = MetricMetrics::new(1.0, 0);

        let measured_size = cache.measure(&mut probe, &metrics, loose());
        assert_eq!(measured_size, Size::new(100.0, 10.0));
        assert_eq!(measured.get(), 1);

        metrics.set_scale(1.25);
        let arranged_size = cache.size_for_arrange(&mut probe, &metrics, loose());
        assert_eq!(arranged_size, Size::new(125.0, 10.0));
        assert_eq!(
            measured.get(),
            2,
            "身份变化后 size_for_arrange 不得裸用旧尺寸"
        );

        cache.mark_dirty("arrange-probe");
        let dirty_size = cache.size_for_arrange(&mut probe, &metrics, loose());
        assert_eq!(dirty_size, Size::new(125.0, 10.0));
        assert_eq!(measured.get(), 3, "脏条目不得被 arrange 直接复用");

        probe.set_version(1);
        let versioned_size = cache.size_for_arrange(&mut probe, &metrics, loose());
        assert_eq!(versioned_size, Size::new(125.0, 10.0));
        assert_eq!(measured.get(), 4, "layout_version 变化必须重新 measure");
    }
}

#[cfg(test)]
mod intrinsic_query_tests {
    use super::*;
    use crate::{EventCtx, EventResult, Rect, RenderCtx, Size, TextStyle};
    use std::cell::Cell;
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::rc::Rc;

    struct FixedMetrics;

    impl TextMetrics for FixedMetrics {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    struct CountingLeaf {
        id: String,
        measured: Rc<Cell<u32>>,
        rect: Rect,
    }

    impl CountingLeaf {
        fn new(id: &str, measured: Rc<Cell<u32>>) -> Self {
            Self {
                id: id.to_string(),
                measured,
                rect: Rect::ZERO,
            }
        }
    }

    impl Widget for CountingLeaf {
        fn id(&self) -> &str {
            &self.id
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

        fn semantics(&self) -> Semantics {
            Semantics::default()
        }
    }

    fn formal() -> Constraints {
        Constraints::loose(Size::new(100.0, 100.0))
    }

    fn viewport() -> Rect {
        Rect::from_size(Size::new(100.0, 100.0))
    }

    fn flex_with_leaf(id: &str, leaf_id: &str, measured: Rc<Cell<u32>>) -> Flex {
        Flex::row(id).push(Box::new(CountingLeaf::new(leaf_id, measured)))
    }

    fn child_rect(flex: &Flex) -> Rect {
        flex.children()[0].rect()
    }

    #[test]
    fn flex_intrinsic_after_formal_measure_does_not_change_arrange() {
        let measured = Rc::new(Cell::new(0));
        let mut flex = flex_with_leaf("query-flex", "query-flex-leaf", measured.clone());
        let metrics = FixedMetrics;
        let mut cache = LayoutCache::new();

        assert_eq!(
            cache.measure(&mut flex, &metrics, formal()),
            Size::new(80.0, 10.0)
        );
        assert_eq!(measured.get(), 1);

        let _ = flex.max_content_size(&metrics, &mut cache);
        assert_eq!(measured.get(), 2, "intrinsic 查询应实际测量一次");

        flex.arrange(viewport(), &metrics, &mut cache);
        assert_eq!(child_rect(&flex).w, 80.0, "arrange 必须使用正式 measured");
        assert_eq!(measured.get(), 2, "arrange 不得触发额外 measure");
    }

    #[test]
    fn flex_intrinsic_before_formal_measure_matches_baseline() {
        let baseline_measured = Rc::new(Cell::new(0));
        let mut baseline = flex_with_leaf(
            "baseline-flex",
            "baseline-flex-leaf",
            baseline_measured.clone(),
        );
        let mut baseline_cache = LayoutCache::new();
        let metrics = FixedMetrics;
        baseline_cache.measure(&mut baseline, &metrics, formal());
        baseline.arrange(viewport(), &metrics, &mut baseline_cache);
        assert_eq!(baseline_measured.get(), 1);

        let queried_measured = Rc::new(Cell::new(0));
        let mut queried = flex_with_leaf(
            "pre-query-flex",
            "pre-query-flex-leaf",
            queried_measured.clone(),
        );
        let mut queried_cache = LayoutCache::new();
        let _ = queried.max_content_size(&metrics, &mut queried_cache);
        queried_cache.measure(&mut queried, &metrics, formal());
        queried.arrange(viewport(), &metrics, &mut queried_cache);

        assert_eq!(child_rect(&queried), child_rect(&baseline));
        assert_eq!(queried.rect(), baseline.rect());
        assert_eq!(
            queried_measured.get(),
            2,
            "一次 intrinsic 查询 + 一次正式 measure"
        );
    }

    #[test]
    fn min_then_max_query_preserves_formal_flex_layout() {
        let measured = Rc::new(Cell::new(0));
        let mut flex = flex_with_leaf("min-max-flex", "min-max-leaf", measured.clone());
        let metrics = FixedMetrics;
        let mut cache = LayoutCache::new();
        cache.measure(&mut flex, &metrics, formal());

        let _ = flex.min_content_size(&metrics, &mut cache);
        let _ = flex.max_content_size(&metrics, &mut cache);
        assert_eq!(measured.get(), 3);

        flex.arrange(viewport(), &metrics, &mut cache);
        assert_eq!(child_rect(&flex).w, 80.0);
        assert_eq!(measured.get(), 3);
    }

    #[test]
    fn max_then_min_query_preserves_formal_flex_layout() {
        let measured = Rc::new(Cell::new(0));
        let mut flex = flex_with_leaf("max-min-flex", "max-min-leaf", measured.clone());
        let metrics = FixedMetrics;
        let mut cache = LayoutCache::new();
        cache.measure(&mut flex, &metrics, formal());

        let _ = flex.max_content_size(&metrics, &mut cache);
        let _ = flex.min_content_size(&metrics, &mut cache);
        assert_eq!(measured.get(), 3);

        flex.arrange(viewport(), &metrics, &mut cache);
        assert_eq!(child_rect(&flex).w, 80.0);
        assert_eq!(measured.get(), 3);
    }

    #[test]
    fn different_query_orders_keep_same_formal_flex_layout() {
        let first_measured = Rc::new(Cell::new(0));
        let mut first = flex_with_leaf("order-a-flex", "order-a-leaf", first_measured.clone());
        let metrics = FixedMetrics;
        let mut first_cache = LayoutCache::new();
        first_cache.measure(&mut first, &metrics, formal());
        let _ = first.min_content_size(&metrics, &mut first_cache);
        let _ = first.max_content_size(&metrics, &mut first_cache);
        first.arrange(viewport(), &metrics, &mut first_cache);

        let second_measured = Rc::new(Cell::new(0));
        let mut second = flex_with_leaf("order-b-flex", "order-b-leaf", second_measured.clone());
        let mut second_cache = LayoutCache::new();
        second_cache.measure(&mut second, &metrics, formal());
        let _ = second.max_content_size(&metrics, &mut second_cache);
        let _ = second.min_content_size(&metrics, &mut second_cache);
        second.arrange(viewport(), &metrics, &mut second_cache);

        assert_eq!(child_rect(&first), child_rect(&second));
        assert_eq!(child_rect(&first).w, 80.0);
        assert_eq!(first_measured.get(), 3);
        assert_eq!(second_measured.get(), 3);
    }

    #[test]
    fn repeated_intrinsic_queries_keep_root_fast_path() {
        let measured = Rc::new(Cell::new(0));
        let mut flex = flex_with_leaf("fast-path-flex", "fast-path-leaf", measured.clone());
        let metrics = FixedMetrics;
        let mut cache = LayoutCache::new();
        let viewport = Size::new(100.0, 100.0);

        let first = layout_tree(&mut flex, viewport, &metrics, &mut cache);
        assert!(!first.skipped);
        assert_eq!(measured.get(), 1);

        let _ = flex.min_content_size(&metrics, &mut cache);
        let _ = flex.max_content_size(&metrics, &mut cache);
        assert_eq!(measured.get(), 3);

        let second = layout_tree(&mut flex, viewport, &metrics, &mut cache);
        assert!(second.skipped, "intrinsic 查询不得永久弄脏正式布局");
        assert_eq!(measured.get(), 3, "fast path 命中时不得重测");
    }

    #[test]
    fn intrinsic_query_does_not_overwrite_formal_descendant_entry() {
        let measured = Rc::new(Cell::new(0));
        let mut flex = flex_with_leaf("cache-flex", "cache-leaf", measured.clone());
        let metrics = FixedMetrics;
        let mut cache = LayoutCache::new();
        let constraints = Constraints::loose(Size::new(100.0, 100.0));

        cache.measure(&mut flex, &metrics, constraints);
        assert_eq!(measured.get(), 1);

        let _ = flex.max_content_size(&metrics, &mut cache);
        assert_eq!(measured.get(), 2);

        let leaf = &mut flex.children_mut().expect("flex children")[0];
        let size = cache.measure(leaf.as_mut(), &metrics, constraints);
        assert_eq!(size, Size::new(80.0, 10.0));
        assert_eq!(measured.get(), 2, "intrinsic Entry 不得覆盖正式后代 Entry");
    }

    #[test]
    fn clear_inside_intrinsic_scope_keeps_query_mode() {
        let measured = Rc::new(Cell::new(0));
        let mut leaf = CountingLeaf::new("clear-leaf", measured.clone());
        let metrics = FixedMetrics;
        let mut cache = LayoutCache::new();
        let constraints = formal();

        assert_eq!(
            cache.measure(&mut leaf, &metrics, constraints),
            Size::new(80.0, 10.0)
        );
        assert_eq!(measured.get(), 1);

        let value = cache.with_intrinsic(|cache| {
            let _ = cache.measure(&mut leaf, &metrics, constraints);
            cache.clear();
            assert_eq!(
                cache.intrinsic_depth, 1,
                "clear 不得退出正在进行的 intrinsic 查询"
            );
            assert!(cache.entries.is_empty(), "clear 应清空正式条目");
            let _ = cache.measure(&mut leaf, &metrics, constraints);
            assert_eq!(
                cache.intrinsic_entries.len(),
                1,
                "clear 后的查询测量仍应写入临时表"
            );
            7u32
        });

        assert_eq!(value, 7);
        assert_eq!(cache.intrinsic_depth, 0, "退出查询必须恢复外层深度");
        assert!(cache.intrinsic_entries.is_empty(), "退出查询必须清理临时表");
        assert!(cache.entries.is_empty(), "clear 后的查询测量不得污染正式表");
        assert_eq!(
            cache.measure(&mut leaf, &metrics, constraints),
            Size::new(80.0, 10.0)
        );
        assert_eq!(
            measured.get(),
            4,
            "正式测量 + 查询测量 + clear 后查询测量 + 正式重测"
        );
    }

    #[test]
    fn mark_all_dirty_inside_intrinsic_scope_keeps_query_mode() {
        let measured = Rc::new(Cell::new(0));
        let mut leaf = CountingLeaf::new("dirty-leaf", measured.clone());
        let metrics = FixedMetrics;
        let mut cache = LayoutCache::new();
        let constraints = formal();

        assert_eq!(
            cache.measure(&mut leaf, &metrics, constraints),
            Size::new(80.0, 10.0)
        );
        assert_eq!(measured.get(), 1);

        cache.with_intrinsic(|cache| {
            let _ = cache.measure(&mut leaf, &metrics, constraints);
            cache.mark_all_dirty();
            assert_eq!(
                cache.intrinsic_depth, 1,
                "mark_all_dirty 不得退出正在进行的 intrinsic 查询"
            );
            assert!(cache.entries.is_empty(), "mark_all_dirty 应清空正式条目");
            let _ = cache.measure(&mut leaf, &metrics, constraints);
            assert_eq!(
                cache.intrinsic_entries.len(),
                1,
                "失效后的查询测量仍应写入临时表"
            );
        });

        assert_eq!(cache.intrinsic_depth, 0);
        assert!(cache.intrinsic_entries.is_empty());
        assert!(
            cache.entries.is_empty(),
            "查询期间标记失效不得通过查询结果复活正式缓存"
        );
        assert_eq!(
            cache.measure(&mut leaf, &metrics, constraints),
            Size::new(80.0, 10.0)
        );
        assert_eq!(
            measured.get(),
            4,
            "正式测量 + 查询测量 + 失效后查询测量 + 正式重测"
        );
    }

    #[test]
    fn nested_intrinsic_queries_share_one_transient_scope() {
        let outer_measured = Rc::new(Cell::new(0));
        let inner_measured = Rc::new(Cell::new(0));
        let mut outer = CountingLeaf::new("nested-outer", outer_measured.clone());
        let mut inner = CountingLeaf::new("nested-inner", inner_measured.clone());
        let metrics = FixedMetrics;
        let mut cache = LayoutCache::new();

        let value = cache.with_intrinsic(|cache| {
            assert_eq!(cache.intrinsic_depth, 1);
            let _ = cache.measure(&mut outer, &metrics, formal());
            let nested = cache.with_intrinsic(|cache| {
                assert_eq!(cache.intrinsic_depth, 2);
                cache.clear();
                assert_eq!(
                    cache.intrinsic_depth, 2,
                    "嵌套查询内的 clear 不得退出当前作用域"
                );
                let _ = cache.measure(&mut inner, &metrics, formal());
                assert_eq!(cache.intrinsic_depth, 2);
                11u32
            });
            assert_eq!(
                cache.intrinsic_depth, 1,
                "嵌套查询退出后必须回到外层查询深度"
            );
            let _ = cache.measure(&mut outer, &metrics, formal());
            assert_eq!(
                cache.intrinsic_entries.len(),
                2,
                "嵌套查询应共享本次查询的临时表"
            );
            assert!(cache.entries.is_empty(), "查询不得写入正式表");
            nested
        });

        assert_eq!(value, 11);
        assert_eq!(outer_measured.get(), 2);
        assert_eq!(inner_measured.get(), 1);
        assert_eq!(cache.intrinsic_depth, 0);
        assert!(cache.intrinsic_entries.is_empty());
        assert!(cache.entries.is_empty());
    }

    #[test]
    fn panic_in_nested_intrinsic_scope_restores_all_depths() {
        let measured = Rc::new(Cell::new(0));
        let mut leaf = CountingLeaf::new("nested-panic-leaf", measured.clone());
        let metrics = FixedMetrics;
        let mut cache = LayoutCache::new();
        let constraints = formal();

        assert_eq!(
            cache.measure(&mut leaf, &metrics, constraints),
            Size::new(80.0, 10.0)
        );
        assert_eq!(measured.get(), 1);

        let panicked = catch_unwind(AssertUnwindSafe(|| {
            cache.with_intrinsic(|cache| {
                cache.with_intrinsic(|cache| {
                    let _ = cache.measure(
                        &mut leaf,
                        &metrics,
                        Constraints::loose(Size::new(200.0, 200.0)),
                    );
                    panic!("nested intrinsic query panic");
                });
            });
        }));

        assert!(panicked.is_err());
        assert_eq!(cache.intrinsic_depth, 0, "嵌套 panic 后必须退出所有查询");
        assert!(
            cache.intrinsic_entries.is_empty(),
            "panic 后不得残留临时条目"
        );
        assert_eq!(
            cache.measure(&mut leaf, &metrics, constraints),
            Size::new(80.0, 10.0)
        );
        assert_eq!(
            measured.get(),
            2,
            "panic 清理后正式缓存应仍然命中，不得重新测量"
        );
    }

    #[test]
    fn panic_in_intrinsic_scope_restores_formal_cache_state() {
        let measured = Rc::new(Cell::new(0));
        let mut leaf = CountingLeaf::new("panic-leaf", measured.clone());
        let metrics = FixedMetrics;
        let mut cache = LayoutCache::new();
        let constraints = formal();

        assert_eq!(
            cache.measure(&mut leaf, &metrics, constraints),
            Size::new(80.0, 10.0)
        );
        assert_eq!(measured.get(), 1);

        let panicked = catch_unwind(AssertUnwindSafe(|| {
            cache.with_intrinsic(|cache| {
                let _ = cache.measure(
                    &mut leaf,
                    &metrics,
                    Constraints::loose(Size::new(200.0, 200.0)),
                );
                panic!("intrinsic query panic");
            });
        }));
        assert!(panicked.is_err());
        assert_eq!(cache.intrinsic_depth, 0, "panic 后必须退出查询作用域");
        assert!(
            cache.intrinsic_entries.is_empty(),
            "panic 后 query 表不得残留"
        );
        let after_query = measured.get();
        assert!(after_query >= 2, "intrinsic query 必须先实际测量过");

        assert_eq!(
            cache.measure(&mut leaf, &metrics, constraints),
            Size::new(80.0, 10.0)
        );
        assert_eq!(
            measured.get(),
            after_query,
            "panic 恢复后正式 Entry 应命中，query 测量次数不得再次增加"
        );
    }
}
