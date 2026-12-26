//! 手写 Flex 布局 + 布局缓存。
//!
//! 三个核心保证：
//!
//! 1. **每个节点每次布局最多 measure 一次**。容器必须通过 [`LayoutCache::measure`]
//!    访问子节点，框架在那里去重。
//!
//! 2. **相同约束下重复布局为 O(1)**。`measure` 结果按
//!    `(id, constraints, layout_version, metric_identity(scale_bits, font_generation, theme_tokens))` 记忆；
//!    这些身份字段与 dirty 都没变时整棵子树不再进入。
//!
//! 3. **无界约束不会产生 inf / NaN**。[`crate::Constraints::unbounded_main`]
//!    只放宽上限，返回的内容尺寸始终有限；滚动容器的子节点排在**内容坐标系**里，
//!    平移由渲染/命中阶段处理。
//!
//! **已做**：wrap（`Flex::wrap(true)`）、align-items（`Flex::align`）、justify-content、
//! per-child min/max、`flex-basis` / `flex-shrink`、margin、aspect-ratio、
//! absolute（`FlexItem::absolute`，相对父容器内容盒定位与拉伸）、`order` 与
//! `LayoutDirection::Rtl` 逻辑轴。
//!
//! **仍不做**：完整 relative / sticky 与书写模式；这些留待样式与国际化阶段。
//! 多行 `align-content`、baseline 对齐与 `FlexItem::relative_offset` 已实现；
//! 默认值保持历史行为。

use crate::fasthash::{fast_map, fast_set, FastMap, FastSet};

use crate::color::Color;
use crate::event::{EventResult, UiEvent};
use crate::geometry::{Edges, Rect, Size};
use crate::theme::ThemeTokens;
use crate::typography::FontGeneration;
use crate::widget::{
    Align, Axis, Constraints, Dimension, EventCtx, FlexItem, Justify, LayoutDirection, RenderCtx,
    Role, Semantics, TextMetrics, Widget,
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
pub(crate) struct MetricIdentity {
    scale_bits: u32,
    font_generation: FontGeneration,
    theme_tokens: ThemeMetricIdentity,
}

/// 影响布局尺寸的 `ThemeTokens` 数值字段，逐项使用精确位模式比较。
///
/// 颜色（`focus_ring.color`）不参与度量，因此不在身份内；其余数值令牌全部
/// 纳入并保守 miss，避免控件新增 token 消费后漏掉缓存失效。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ThemeMetricIdentity([u32; 25]);

impl ThemeMetricIdentity {
    fn from_tokens(tokens: ThemeTokens) -> Self {
        Self([
            tokens.spacing.xs.to_bits(),
            tokens.spacing.sm.to_bits(),
            tokens.spacing.md.to_bits(),
            tokens.spacing.lg.to_bits(),
            tokens.spacing.xl.to_bits(),
            tokens.radius.sm.to_bits(),
            tokens.radius.md.to_bits(),
            tokens.radius.lg.to_bits(),
            tokens.border.width.to_bits(),
            tokens.border.emphasis.to_bits(),
            tokens.shadow.offset_y.to_bits(),
            tokens.shadow.blur.to_bits(),
            tokens.shadow.alpha.to_bits(),
            tokens.control.height.to_bits(),
            tokens.control.padding_x.to_bits(),
            tokens.control.padding_y.to_bits(),
            tokens.control.gap.to_bits(),
            tokens.control.icon_size.to_bits(),
            tokens.focus_ring.width.to_bits(),
            tokens.focus_ring.offset.to_bits(),
            tokens.typography.body_size.to_bits(),
            tokens.typography.label_size.to_bits(),
            tokens.typography.caption_size.to_bits(),
            tokens.typography.line_height.to_bits(),
            tokens.disabled_opacity.to_bits(),
        ])
    }
}

impl MetricIdentity {
    pub(crate) fn from_metrics(metrics: &dyn TextMetrics) -> Self {
        Self {
            scale_bits: metrics.scale().to_bits(),
            font_generation: metrics.font_generation(),
            theme_tokens: ThemeMetricIdentity::from_tokens(metrics.theme_tokens()),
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
    /// metric identity）。布局路径不得裸用；`size_for_arrange` 已走
    /// constraints、identity、version 与 dirty 的 checked 路径。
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
        if let Some(size) = self.arrange_size_by_key(key, constraints, version, identity) {
            return size;
        }
        self.measure(widget, metrics, constraints)
    }

    /// arrange 复用必须同时命中控件实例、约束、当前全局度量环境与脏状态。
    ///
    /// 只比较身份与度量会把在另一组约束下测得的尺寸用于当前可用空间；
    /// Flex 在 `measured.len() != children.len()` 的 fallback 路径中会携带
    /// 当前实际可用空间调用这里，因此 constraints 必须参与匹配。
    fn arrange_size_by_key(
        &self,
        key: u64,
        constraints: Constraints,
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
                    && entry.constraints == constraints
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
    let floor = finite_non_negative(resolve_bound(min, avail, 0.0, scale));
    let ceil = match max {
        Dimension::Auto => f32::INFINITY,
        d => {
            let resolved = resolve_bound(d, avail, v, scale);
            if resolved.is_nan() {
                f32::INFINITY
            } else {
                resolved
            }
        }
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
    let floor = finite_non_negative(resolve_bound(min, avail, 0.0, scale));
    let ceil = match max {
        Dimension::Auto => f32::INFINITY,
        d => {
            let resolved = resolve_bound(d, avail, v, scale);
            if resolved.is_nan() {
                f32::INFINITY
            } else {
                resolved
            }
        }
    };
    let out = v.max(floor).min(ceil);
    if out.is_finite() {
        out.max(0.0)
    } else {
        v.max(0.0)
    }
}

fn finite_or_zero(v: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

fn finite_non_negative(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 {
        v
    } else {
        0.0
    }
}

fn sanitize_padding(padding: Edges) -> Edges {
    Edges {
        top: finite_or_zero(padding.top),
        right: finite_or_zero(padding.right),
        bottom: finite_or_zero(padding.bottom),
        left: finite_or_zero(padding.left),
    }
}

fn finite_shrink(item: FlexItem) -> f32 {
    finite_non_negative(item.shrink)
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
    // margin 占用容器内容盒：夹取上限按 margin 让出空间（默认 margin=0 时与
    // 旧实现逐像素一致）。百分比 min/max 仍按完整容器内容盒解析。
    let margin = scaled_margin(item, scale);
    let (m_main, m_cross) = margin_main_cross(axis, margin);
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
    let mut main_out = clamp_axis(main, mw, mh, main_avail, scale);
    let mut cross_out = clamp_axis(cross, cw, ch, cross_avail, scale);
    if main_avail.is_finite() {
        main_out = main_out.min((main_avail - m_main).max(0.0));
    }
    if cross_avail.is_finite() {
        cross_out = cross_out.min((cross_avail - m_cross).max(0.0));
    }
    (main_out, cross_out)
}

/// 主轴尺寸来源：`basis` 非 `Auto` 时优先，否则退回 `width` / `height`。
fn main_dimension(axis: Axis, item: FlexItem) -> Dimension {
    if matches!(item.basis, Dimension::Auto) {
        match axis {
            Axis::Horizontal => item.width,
            Axis::Vertical => item.height,
        }
    } else {
        item.basis
    }
}

/// 主轴增长权重：`width` / `height` 上的 `Flex` 优先，其次 `basis` 上的 `Flex`。
fn grow_factor(axis: Axis, item: FlexItem) -> Option<f32> {
    let explicit = match axis {
        Axis::Horizontal => item.width,
        Axis::Vertical => item.height,
    };
    explicit.flex_factor().or_else(|| item.basis.flex_factor())
}

/// 交叉轴尺寸来源。
fn cross_dimension(axis: Axis, item: FlexItem) -> Dimension {
    match axis {
        Axis::Horizontal => item.height,
        Axis::Vertical => item.width,
    }
}

/// 弹性子项在分配 grow / shrink 之前的主轴基准尺寸（内容盒，不含 margin）。
///
/// * `basis` 非 `Auto` 且非 `Flex`：`resolve_item_size` 已把基准解析进 `size`，
///   直接沿用。
/// * `basis: Auto`（或 `Flex`）配合 `width/height: Flex`：基准 0，只分配剩余
///   空间 —— 与引入 `basis` 之前的历史语义逐像素一致。
/// * 非弹性项：取解析后的主轴尺寸。
fn main_base(axis: Axis, size: Size, item: FlexItem) -> f32 {
    let size_main = match axis {
        Axis::Horizontal => size.w,
        Axis::Vertical => size.h,
    };
    if grow_factor(axis, item).is_some()
        && matches!(item.basis, Dimension::Auto | Dimension::Flex(_))
    {
        0.0
    } else {
        size_main
    }
}

/// 主轴 min/max 约束。
fn main_bounds(axis: Axis, item: FlexItem) -> (Dimension, Dimension) {
    match axis {
        Axis::Horizontal => (item.min_width, item.max_width),
        Axis::Vertical => (item.min_height, item.max_height),
    }
}

/// 主轴 min/max 的最终有效上下界（内容盒）。
///
/// 与 [`clamp_pair`] 保持一致：`Px` 按 DPI 缩放、`Percent` 按容器内容盒
/// 解析，并扣除该子项的 margin 占用；显式 `max < min` 时沿用
/// [`clamp_axis`] 的“上限胜出”语义。
fn resolved_main_bounds(axis: Axis, item: FlexItem, main_avail: f32, scale: f32) -> (f32, f32) {
    if item.absolute.is_some() {
        return (0.0, f32::INFINITY);
    }
    let (min_dim, max_dim) = main_bounds(axis, item);
    let mut floor = finite_non_negative(resolve_bound(min_dim, main_avail, 0.0, scale));
    let margin = scaled_margin(item, scale);
    let (m_main, _) = margin_main_cross(axis, margin);
    let mut ceiling = match max_dim {
        Dimension::Auto | Dimension::Flex(_) => f32::INFINITY,
        _ => {
            let resolved = resolve_bound(max_dim, main_avail, 0.0, scale);
            if resolved.is_nan() {
                f32::INFINITY
            } else {
                resolved
            }
        }
    };
    if main_avail.is_finite() {
        ceiling = ceiling
            .min(main_avail.max(0.0))
            .min((main_avail - m_main).max(0.0));
    }
    if ceiling.is_finite() {
        floor = floor.min(ceiling);
    }
    (floor, ceiling)
}

/// margin 按 DPI 缩放后的物理像素（负值按 0 处理）。
fn scaled_margin(item: FlexItem, scale: f32) -> Edges {
    let m = item.margin;
    let scale = finite_or_zero(scale);
    Edges {
        top: finite_non_negative(m.top) * scale,
        right: finite_non_negative(m.right) * scale,
        bottom: finite_non_negative(m.bottom) * scale,
        left: finite_non_negative(m.left) * scale,
    }
}

/// margin 的主轴/交叉轴总占用。
fn margin_main_cross(axis: Axis, margin: Edges) -> (f32, f32) {
    match axis {
        Axis::Horizontal => (margin.left + margin.right, margin.top + margin.bottom),
        Axis::Vertical => (margin.top + margin.bottom, margin.left + margin.right),
    }
}

/// 有效宽高比（`width / height`）。
fn valid_aspect_ratio(item: FlexItem) -> Option<f32> {
    item.aspect_ratio
        .filter(|ratio| ratio.is_finite() && *ratio > 0.0)
}

/// 由主轴长度按 `width / height` 比例推导交叉轴长度。
fn cross_from_main(axis: Axis, main: f32, ratio: f32) -> f32 {
    match axis {
        Axis::Horizontal => main / ratio,
        Axis::Vertical => main * ratio,
    }
}

/// 由交叉轴长度按 `width / height` 比例推导主轴长度。
fn main_from_cross(axis: Axis, cross: f32, ratio: f32) -> f32 {
    match axis {
        Axis::Horizontal => cross * ratio,
        Axis::Vertical => cross / ratio,
    }
}

/// 把 margin 从可用尺寸里扣掉（无界轴保持无界）。
fn inset_size(avail: Size, margin: Edges) -> Size {
    if margin.top == 0.0 && margin.right == 0.0 && margin.bottom == 0.0 && margin.left == 0.0 {
        return avail;
    }
    Size::new(
        if avail.w.is_finite() {
            (avail.w - margin.horizontal()).max(0.0)
        } else {
            avail.w
        },
        if avail.h.is_finite() {
            (avail.h - margin.vertical()).max(0.0)
        } else {
            avail.h
        },
    )
}

/// 按 `shrink` 权重把主轴基准尺寸收缩到可用长度以内，不低于各自下限。
///
/// 只有存在 `shrink > 0` 的项且确实溢出时才会调用；返回与 `bases` 等长的
/// 最终主轴长度。容量不足且所有可收缩项都触底时允许剩余溢出（由外层裁切）。
fn shrink_main_sizes(bases: &[f32], shrink: &[f32], floors: &[f32], avail: f32) -> Vec<f32> {
    let mut out = bases.to_vec();
    let total: f32 = out.iter().sum();
    let mut deficit = (total - avail).max(0.0);
    let rounds = out.len().saturating_add(1).max(1);
    for _ in 0..rounds {
        if deficit <= 0.01 {
            break;
        }
        let mut weight = 0.0f32;
        for i in 0..out.len() {
            let reducible = (out[i] - floors.get(i).copied().unwrap_or(0.0)).max(0.0);
            if reducible > 0.01 {
                weight += shrink.get(i).copied().unwrap_or(0.0).max(0.0) * bases[i].max(1e-6);
            }
        }
        if weight <= 0.0 {
            break;
        }
        let mut used = 0.0f32;
        for i in 0..out.len() {
            let floor = floors.get(i).copied().unwrap_or(0.0);
            let reducible = (out[i] - floor).max(0.0);
            if reducible <= 0.01 {
                continue;
            }
            let w = shrink.get(i).copied().unwrap_or(0.0).max(0.0) * bases[i].max(1e-6);
            if w <= 0.0 {
                continue;
            }
            let take = (deficit * w / weight).min(reducible);
            out[i] -= take;
            used += take;
        }
        if used <= 1e-4 {
            break;
        }
        deficit -= used;
    }
    out
}

/// 按 grow 权重把主轴基准尺寸分配到可用长度，并迭代冻结触顶/触底项。
///
/// 非 grow 项直接冻结在 clamp 后的基准；active 项每轮按剩余空间分配，再按
/// `[floor, ceiling]` clamp。总 violation 为正时冻结所有触底项，为负时冻结
/// 所有触顶项；再次分配直到全部冻结。无显式上下界时与旧的一次均分结果一致。
fn grow_main_sizes(
    bases: &[f32],
    factors: &[f32],
    floors: &[f32],
    ceilings: &[f32],
    avail: f32,
) -> Vec<f32> {
    let n = bases.len();
    let mut out = vec![0.0f32; n];
    if n == 0 {
        return out;
    }
    let mut frozen = vec![false; n];
    let mut active_factors = vec![0.0f32; n];
    let mut active_floors = vec![0.0f32; n];
    let mut active_ceilings = vec![f32::INFINITY; n];
    for i in 0..n {
        let base = finite_non_negative(bases[i]);
        let raw_floor = floors.get(i).copied().unwrap_or(0.0);
        let raw_ceiling = ceilings.get(i).copied().unwrap_or(f32::INFINITY);
        let floor = if raw_floor.is_finite() {
            raw_floor
        } else {
            0.0
        };
        let ceiling = if raw_ceiling.is_nan() || raw_ceiling == f32::NEG_INFINITY {
            f32::INFINITY
        } else {
            raw_ceiling
        };
        let floor = if ceiling.is_finite() {
            floor.min(ceiling)
        } else {
            floor
        };
        let factor = factors.get(i).copied().unwrap_or(0.0);
        if factor.is_finite() && factor > 0.0 {
            active_factors[i] = factor;
            active_floors[i] = floor;
            active_ceilings[i] = ceiling;
            out[i] = base;
        } else {
            out[i] = base.max(floor).min(ceiling);
            frozen[i] = true;
        }
    }
    let avail = if avail.is_nan() { 0.0 } else { avail.max(0.0) };
    let mut targets = vec![0.0f32; n];
    for _ in 0..=n {
        let mut frozen_sum = 0.0f32;
        let mut unfrozen_base_sum = 0.0f32;
        let mut total_factor = 0.0f32;
        let mut unfrozen = 0usize;
        for i in 0..n {
            if frozen[i] {
                frozen_sum += out[i];
            } else {
                unfrozen += 1;
                unfrozen_base_sum += finite_non_negative(bases[i]);
                total_factor += active_factors[i];
            }
        }
        if unfrozen == 0 || total_factor <= 0.0 {
            break;
        }
        let remaining = (avail - frozen_sum - unfrozen_base_sum).max(0.0);
        let mut total_violation = 0.0f32;
        for i in 0..n {
            if frozen[i] {
                continue;
            }
            let base = finite_non_negative(bases[i]);
            let raw = base + remaining * active_factors[i] / total_factor;
            let target = raw.max(active_floors[i]).min(active_ceilings[i]);
            targets[i] = target;
            total_violation += if target.is_finite() && raw.is_finite() {
                target - raw
            } else if target.is_finite() && raw > target {
                f32::NEG_INFINITY
            } else if raw.is_finite() && target > raw {
                f32::INFINITY
            } else {
                0.0
            };
        }
        if total_violation > 1e-4 {
            let mut froze = false;
            for i in 0..n {
                if !frozen[i] {
                    let base = finite_non_negative(bases[i]);
                    let raw = base + remaining * active_factors[i] / total_factor;
                    if targets[i] > raw {
                        out[i] = active_floors[i].min(active_ceilings[i]);
                        frozen[i] = true;
                        froze = true;
                    }
                }
            }
            if !froze {
                for i in 0..n {
                    if !frozen[i] {
                        out[i] = targets[i];
                        frozen[i] = true;
                    }
                }
                break;
            }
        } else if total_violation < -1e-4 {
            let mut froze = false;
            for i in 0..n {
                if frozen[i] {
                    continue;
                }
                let base = finite_non_negative(bases[i]);
                let raw = base + remaining * active_factors[i] / total_factor;
                if targets[i] < raw {
                    out[i] = active_ceilings[i];
                    frozen[i] = true;
                    froze = true;
                }
            }
            if !froze {
                for i in 0..n {
                    if !frozen[i] {
                        out[i] = targets[i];
                        frozen[i] = true;
                    }
                }
                break;
            }
        } else {
            for i in 0..n {
                if !frozen[i] {
                    out[i] = targets[i];
                    frozen[i] = true;
                }
            }
            break;
        }
    }
    for i in 0..n {
        if !frozen[i] {
            out[i] = targets[i];
        }
    }
    out
}

/// 解析一行 Flex 子项的最终主轴尺寸（内容盒，不含 margin）。
///
/// 同时服务于 wrap 分行回填与纵向布局：先用 `basis` / 固定尺寸 / 内容尺寸
/// 得到基准，再在“总基准 + margin + gap”与可用主轴长度之间分配 grow 或按
/// `shrink` 收缩。返回长度与 `measured` 一致。
fn resolve_line_main_sizes(
    axis: Axis,
    measured: &[(Size, FlexItem)],
    main_avail: f32,
    gap: f32,
    scale: f32,
) -> Vec<f32> {
    resolve_line_main_sizes_with_exempt(axis, measured, main_avail, gap, scale, &[])
}

fn resolve_line_main_sizes_with_exempt(
    axis: Axis,
    measured: &[(Size, FlexItem)],
    main_avail: f32,
    gap: f32,
    scale: f32,
    exempt_upper: &[bool],
) -> Vec<f32> {
    let n = measured.len();
    if n == 0 {
        return Vec::new();
    }
    let mut bases = Vec::with_capacity(n);
    let mut shrink_factors = Vec::with_capacity(n);
    let mut grow_factors = Vec::with_capacity(n);
    let mut margins_total = 0.0f32;
    let mut flex_total = 0.0f32;
    let mut shrink_total = 0.0f32;
    let mut flow_count = 0usize;
    for (size, item) in measured {
        if item.absolute.is_some() {
            bases.push(0.0);
            shrink_factors.push(0.0);
            grow_factors.push(0.0);
            continue;
        }
        flow_count += 1;
        let margin = scaled_margin(*item, scale);
        margins_total += margin_main_cross(axis, margin).0;
        bases.push(main_base(axis, *size, *item));
        if let Some(factor) = grow_factor(axis, *item) {
            flex_total += factor;
            grow_factors.push(factor);
        } else {
            grow_factors.push(0.0);
        }
        shrink_factors.push(finite_shrink(*item));
        shrink_total += finite_shrink(*item);
    }
    let gaps = if flow_count > 1 {
        gap * (flow_count - 1) as f32
    } else {
        0.0
    };
    let avail_for_items = (main_avail - margins_total - gaps).max(0.0);
    let base_total: f32 = bases.iter().sum();
    if shrink_total > 0.0 && base_total - avail_for_items > 0.01 {
        let floors: Vec<f32> = measured
            .iter()
            .map(|(_, item)| {
                if item.absolute.is_some() {
                    return 0.0;
                }
                let (min_dim, _) = main_bounds(axis, *item);
                resolve_bound(min_dim, main_avail, 0.0, scale).max(0.0)
            })
            .collect();
        return shrink_main_sizes(&bases, &shrink_factors, &floors, avail_for_items);
    }
    if flex_total > 0.0 {
        let mut floors = Vec::with_capacity(n);
        let mut ceilings = Vec::with_capacity(n);
        for (index, (_, item)) in measured.iter().enumerate() {
            if exempt_upper.get(index).copied().unwrap_or(false) {
                floors.push(0.0);
                ceilings.push(f32::INFINITY);
            } else {
                let (floor, ceiling) = resolved_main_bounds(axis, *item, main_avail, scale);
                floors.push(floor);
                ceilings.push(ceiling);
            }
        }
        return grow_main_sizes(&bases, &grow_factors, &floors, &ceilings, avail_for_items);
    }
    bases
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
    main_axis: Option<Axis>,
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
        // `basis: Percent` 以主轴内容盒为基数；不随主轴重解析会让 arrange
        // 继续用 measure 阶段的旧尺寸（与 `width: Percent` 同样的漂移）。
        // 绝对定位项忽略 `basis`：只重解析显式的 `width` / `height` 百分比。
        if item.absolute.is_none() {
            if let Some(axis) = main_axis {
                let rebase_main = match axis {
                    Axis::Horizontal => rebase_width,
                    Axis::Vertical => rebase_height,
                };
                if rebase_main {
                    if let Dimension::Percent(p) = item.basis {
                        let base = match axis {
                            Axis::Horizontal => inner.w,
                            Axis::Vertical => inner.h,
                        };
                        if base.is_finite() && base >= 0.0 {
                            let (min_dim, max_dim) = main_bounds(axis, *item);
                            let resolved =
                                clamp_axis(base * (p / 100.0), min_dim, max_dim, base, scale);
                            match axis {
                                Axis::Horizontal => size.w = resolved,
                                Axis::Vertical => size.h = resolved,
                            }
                        }
                    }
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
fn natural_inner_size(axis: Axis, measured: &[(Size, FlexItem)], gap: f32, scale: f32) -> Size {
    let mut main = 0.0f32;
    let mut cross = 0.0f32;
    let mut flow_count = 0usize;
    for (size, item) in measured {
        if item.absolute.is_some() {
            continue;
        }
        flow_count += 1;
        let margin = scaled_margin(*item, scale);
        let (m_main, m_cross) = margin_main_cross(axis, margin);
        let (m, c) = match axis {
            Axis::Horizontal => (size.w, size.h),
            Axis::Vertical => (size.h, size.w),
        };
        main += m + m_main;
        cross = cross.max(c + m_cross);
    }
    if flow_count > 1 {
        main += gap * (flow_count - 1) as f32;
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
    let main_dim = main_dimension(axis, item);
    let cross_dim = cross_dimension(axis, item);
    let (main_content, cross_content) = match axis {
        Axis::Horizontal => (content.w, content.h),
        Axis::Vertical => (content.h, content.w),
    };
    let (main_avail, cross_avail) = match axis {
        Axis::Horizontal => (inner_max.w, inner_max.h),
        Axis::Vertical => (inner_max.h, inner_max.w),
    };
    let mut main = match main_dim {
        Dimension::Px(v) => v * scale,
        Dimension::Percent(p) if main_avail.is_finite() => main_avail * (p / 100.0),
        Dimension::Percent(_) | Dimension::Flex(_) | Dimension::Auto => main_content,
    };
    let mut cross = match cross_dim {
        Dimension::Px(v) => v * scale,
        Dimension::Percent(p) if cross_avail.is_finite() => cross_avail * (p / 100.0),
        Dimension::Percent(_) => cross_content,
        Dimension::Flex(_) | Dimension::Auto => cross_content,
    };
    if let Some(ratio) = valid_aspect_ratio(item) {
        match (
            matches!(main_dim, Dimension::Auto),
            matches!(cross_dim, Dimension::Auto),
        ) {
            // 交叉轴未显式指定：按主轴（内容或显式尺寸）推导。
            (_, true) => cross = cross_from_main(axis, main, ratio),
            // 仅主轴为 Auto：由交叉轴显式尺寸推导主轴。
            (true, false) => main = main_from_cross(axis, cross, ratio),
            (false, false) => {}
        }
    }
    let (main, cross) = clamp_pair(axis, item, main_avail, cross_avail, main, cross, scale);
    match axis {
        Axis::Horizontal => Size::new(main, cross),
        Axis::Vertical => Size::new(cross, main),
    }
}

/// 绝对定位子项在 measure 阶段解析出的内容尺寸。
///
/// 绝对定位项脱离 Flex 流：`basis` / grow / shrink 不参与；`width` / `height`
/// 的 `Px`、`Percent`、`Auto` 与 `Flex`（按内容）语义与普通项一致。
pub(crate) fn resolve_absolute_size(
    item: FlexItem,
    inner_max: Size,
    content: Size,
    scale: f32,
) -> Size {
    let mut width = match item.width {
        Dimension::Px(v) => v * scale,
        Dimension::Percent(p) if inner_max.w.is_finite() => inner_max.w * (p / 100.0),
        _ => content.w,
    };
    let mut height = match item.height {
        Dimension::Px(v) => v * scale,
        Dimension::Percent(p) if inner_max.h.is_finite() => inner_max.h * (p / 100.0),
        _ => content.h,
    };
    if let Some(ratio) = valid_aspect_ratio(item) {
        match (
            matches!(item.width, Dimension::Auto),
            matches!(item.height, Dimension::Auto),
        ) {
            (_, true) => height = width / ratio,
            (true, false) => width = height * ratio,
            (false, false) => {}
        }
    }
    let width = clamp_axis_content(width, item.min_width, item.max_width, inner_max.w, scale);
    let height = clamp_axis_content(height, item.min_height, item.max_height, inner_max.h, scale);
    Size::new(width, height)
}

/// 绝对定位的纯几何部分：给定已解析的尺寸，算出相对内容盒的矩形。
///
/// 规则：
/// * 只给一边：贴该边按偏移 + margin 定位；
/// * 给相对两边且该轴尺寸为 `Auto` / `Flex`：沿该轴拉伸；
/// * 两边都未给：从内容盒原点 + margin 开始；
/// * `min/max` 始终生效；绝对定位**允许溢出**容器（逃生舱语义）。
///
/// `backfilled_height`：宽度相关的文本高度回填结果；`Some` 时覆盖
/// `Auto` 高度（与历史行为一致）。
pub(crate) fn absolute_frame(
    item: FlexItem,
    size: Size,
    container: Rect,
    scale: f32,
    backfilled_height: Option<f32>,
) -> Rect {
    let Some(placement) = item.absolute else {
        return Rect::new(container.x, container.y, size.w, size.h);
    };
    let left = placement.left.map(|v| v * scale);
    let right = placement.right.map(|v| v * scale);
    let top = placement.top.map(|v| v * scale);
    let bottom = placement.bottom.map(|v| v * scale);
    let margin = scaled_margin(item, scale);
    let inner_w = (container.w - margin.horizontal()).max(0.0);
    let inner_h = (container.h - margin.vertical()).max(0.0);
    let stretch_w = left.is_some()
        && right.is_some()
        && matches!(item.width, Dimension::Auto | Dimension::Flex(_));
    let stretch_h = top.is_some()
        && bottom.is_some()
        && matches!(item.height, Dimension::Auto | Dimension::Flex(_));
    let mut width = if stretch_w {
        (inner_w - left.unwrap_or(0.0) - right.unwrap_or(0.0)).max(0.0)
    } else {
        size.w
    };
    let mut height = if stretch_h {
        (inner_h - top.unwrap_or(0.0) - bottom.unwrap_or(0.0)).max(0.0)
    } else {
        size.h
    };
    if let Some(ratio) = valid_aspect_ratio(item) {
        if matches!(item.height, Dimension::Auto) && !stretch_h {
            height = width / ratio;
        } else if matches!(item.width, Dimension::Auto) && !stretch_w {
            width = height * ratio;
        }
    }
    if let Some(value) = backfilled_height {
        height = value;
    }
    width = clamp_axis_content(width, item.min_width, item.max_width, container.w, scale);
    height = clamp_axis_content(height, item.min_height, item.max_height, container.h, scale);
    let x = match (left, right) {
        (Some(l), _) => container.x + l + margin.left,
        (None, Some(r)) => container.right() - r - margin.right - width,
        (None, None) => container.x + margin.left,
    };
    let y = match (top, bottom) {
        (Some(t), _) => container.y + t + margin.top,
        (None, Some(b)) => container.bottom() - b - margin.bottom - height,
        (None, None) => container.y + margin.top,
    };
    Rect::new(x, y, width, height)
}

/// 计算绝对定位子项的最终矩形（相对父容器内容盒 `container`），并按需回填高度。
fn absolute_rect(
    item: FlexItem,
    size: Size,
    container: Rect,
    metrics: &dyn TextMetrics,
    cache: &mut LayoutCache,
    child: &mut dyn Widget,
) -> Rect {
    let scale = metrics.scale();
    let rect = absolute_frame(item, size, container, scale, None);
    let needs_backfill = matches!(item.height, Dimension::Auto)
        && valid_aspect_ratio(item).is_none()
        && child.is_width_dependent_height()
        && rect.w.is_finite();
    if !needs_backfill {
        return rect;
    }
    let Some(value) = child.height_for_width(metrics, rect.w.max(0.0), cache) else {
        return rect;
    };
    let height = clamp_axis_content(value, item.min_height, item.max_height, container.h, scale);
    absolute_frame(item, size, container, scale, Some(height))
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
    let padding = sanitize_padding(padding);
    let gap = finite_or_zero(gap);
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
        let margin = scaled_margin(item, scale);
        let child_max = inset_size(inner_max, margin);
        let content = cache.measure(child.as_mut(), metrics, Constraints::loose(child_max));
        if item.absolute.is_some() {
            let size = resolve_absolute_size(item, inner_max, content, scale);
            measured.push((size, item));
            continue;
        }
        supports_width_dependent |= child.is_width_dependent_height();

        let size = resolve_item_size(axis, item, inner_max, content, scale);
        let (main, cross) = match axis {
            Axis::Horizontal => (size.w, size.h),
            Axis::Vertical => (size.h, size.w),
        };
        let (m_main, m_cross) = margin_main_cross(axis, margin);
        main_total += main + m_main;
        cross_max = cross_max.max(cross + m_cross);
        visible += 1;
        // **存"解析后的尺寸"而不是控件自报的尺寸**：这是 measure 与 arrange
        // 对 `Px`/`Percent` 达成一致的关键。旧实现存自报尺寸，arrange 再按容器的
        // 实际 rect 重算一次百分比 —— 只要容器尺寸是内容驱动的（自动高度 + `Align::Center`），
        // 两处就会得出不同结果：量出 100 高的列，子项摆进去只有 50 高（列里留空洞）。
        measured.push((size, item));
    }

    // 第二遍：宽度已知后，让文字类控件按最终宽度回填高度。
    //
    // 默认实现返回 `None`，因此旧控件不会进入下面任何计算，测量结果与加
    // `height_for_width` 之前完全一致。只有真正返回 `Some` 时才重算主轴/交叉轴
    // 汇总，避免默认路径新增分配和虚调用之外的副作用。
    let mut width_dependent = false;
    let flow_count = measured
        .iter()
        .filter(|(_, item)| item.absolute.is_none())
        .count();
    if supports_width_dependent && flow_count > 0 {
        let main_avail = match axis {
            Axis::Horizontal => inner_max.w,
            Axis::Vertical => inner_max.h,
        };
        let cross_avail = match axis {
            Axis::Horizontal => inner_max.h,
            Axis::Vertical => inner_max.w,
        };
        let gaps = gap * flow_count.saturating_sub(1) as f32;
        let mut base_total = 0.0f32;
        let mut flex_total = 0.0f32;
        let mut margins_total = 0.0f32;
        let mut shrink_total = 0.0f32;
        let mut bases = Vec::with_capacity(measured.len());
        let mut shrink_factors = Vec::with_capacity(measured.len());
        let mut grow_factors = Vec::with_capacity(measured.len());
        for (size, item) in measured.iter() {
            if item.absolute.is_some() {
                bases.push(0.0);
                shrink_factors.push(0.0);
                grow_factors.push(0.0);
                continue;
            }
            let base = main_base(axis, *size, *item);
            bases.push(base);
            base_total += base;
            if let Some(factor) = grow_factor(axis, *item) {
                flex_total += factor;
                grow_factors.push(factor);
            } else {
                grow_factors.push(0.0);
            }
            margins_total += margin_main_cross(axis, scaled_margin(*item, scale)).0;
            let shrink = finite_shrink(*item);
            shrink_factors.push(shrink);
            shrink_total += shrink;
        }
        let avail_for_items = (main_avail - margins_total - gaps).max(0.0);
        let shrunk = if shrink_total > 0.0 && base_total - avail_for_items > 0.01 {
            let floors: Vec<f32> = measured
                .iter()
                .map(|(_, item)| {
                    if item.absolute.is_some() {
                        return 0.0;
                    }
                    let (min_dim, _) = main_bounds(axis, *item);
                    resolve_bound(min_dim, main_avail, 0.0, scale).max(0.0)
                })
                .collect();
            Some(shrink_main_sizes(
                &bases,
                &shrink_factors,
                &floors,
                avail_for_items,
            ))
        } else {
            None
        };
        let grown = if shrunk.is_none() && flex_total > 0.0 {
            let mut floors = Vec::with_capacity(measured.len());
            let mut ceilings = Vec::with_capacity(measured.len());
            for (_, item) in measured.iter() {
                if item.absolute.is_some() {
                    floors.push(0.0);
                    ceilings.push(f32::INFINITY);
                } else {
                    let (floor, ceiling) = resolved_main_bounds(axis, *item, main_avail, scale);
                    floors.push(floor);
                    ceilings.push(ceiling);
                }
            }
            Some(grow_main_sizes(
                &bases,
                &grow_factors,
                &floors,
                &ceilings,
                avail_for_items,
            ))
        } else {
            None
        };

        let mut changed = false;
        for (idx, child) in children.iter_mut().enumerate() {
            if measured[idx].1.absolute.is_some() {
                continue;
            }
            if !child.is_width_dependent_height() {
                continue;
            }
            let (size, item) = measured[idx];
            // 宽高比优先：交叉轴由主轴按比例推导，不再询问 height_for_width。
            if valid_aspect_ratio(item).is_some() && matches!(item.height, Dimension::Auto) {
                continue;
            }
            let (size_main, size_cross) = match axis {
                Axis::Horizontal => (size.w, size.h),
                Axis::Vertical => (size.h, size.w),
            };
            let main = if let Some(sizes) = &shrunk {
                sizes[idx]
            } else if let Some(sizes) = &grown {
                sizes[idx]
            } else {
                size_main
            };
            let (main, cross) =
                clamp_pair(axis, item, main_avail, cross_avail, main, size_cross, scale);
            let (_, m_cross) = margin_main_cross(axis, scaled_margin(item, scale));
            let cross_area = if cross_avail.is_finite() {
                (cross_avail - m_cross).max(0.0)
            } else {
                cross_avail
            };
            let width = match axis {
                Axis::Horizontal => main,
                Axis::Vertical => {
                    let auto_width = matches!(item.width, Dimension::Auto);
                    let resolved = if auto_width && align == Align::Stretch {
                        cross_area
                    } else {
                        cross
                    };
                    if resolved.is_finite() {
                        resolved.min(cross_area.max(0.0))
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
            for (size, item) in measured.iter() {
                if item.absolute.is_some() {
                    continue;
                }
                let margin = scaled_margin(*item, scale);
                let (m_main, m_cross) = margin_main_cross(axis, margin);
                let (main, cross) = match axis {
                    Axis::Horizontal => (size.w, size.h),
                    Axis::Vertical => (size.h, size.w),
                };
                main_total += main + m_main;
                cross_max = cross_max.max(cross + m_cross);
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
    flex_arrange_impl(
        axis,
        padding,
        gap,
        align,
        justify,
        LayoutDirection::Ltr,
        children,
        rect,
        metrics,
        cache,
        measured,
        None,
        true,
    );
}

/// 带逻辑方向的私有 arrange 入口；公开 [`flex_arrange_with`] 保持 LTR 兼容语义。
#[allow(clippy::too_many_arguments)]
fn flex_arrange_with_direction(
    axis: Axis,
    padding: Edges,
    gap: f32,
    align: Align,
    justify: Justify,
    direction: LayoutDirection,
    children: &mut [Box<dyn Widget>],
    rect: Rect,
    metrics: &dyn TextMetrics,
    cache: &mut LayoutCache,
    measured: &[(Size, FlexItem)],
) {
    flex_arrange_impl(
        axis, padding, gap, align, justify, direction, children, rect, metrics, cache, measured,
        None, true,
    );
}

#[allow(clippy::too_many_arguments)]
fn flex_arrange_impl(
    axis: Axis,
    padding: Edges,
    gap: f32,
    align: Align,
    justify: Justify,
    direction: LayoutDirection,
    children: &mut [Box<dyn Widget>],
    rect: Rect,
    metrics: &dyn TextMetrics,
    cache: &mut LayoutCache,
    measured: &[(Size, FlexItem)],
    subset: Option<&[usize]>,
    place_absolute: bool,
) {
    // 尺寸本身消费的是 measure 阶段**已经缩放**的解析值；但 `min/max` 是 `Dimension`，
    // 每次 clamp 都要用**同一个** DPI 缩放去解析（见 `resolve_bound`），所以这里仍需 metrics。
    if children.is_empty() {
        return;
    }
    let scale = metrics.scale();
    let padding = sanitize_padding(padding);
    let gap = finite_or_zero(gap);
    let inner = rect.inset(padding);
    let (main_avail, cross_avail) = match axis {
        Axis::Horizontal => (inner.w, inner.h),
        Axis::Vertical => (inner.h, inner.w),
    };

    // 正常路径复用 measure 快照；仅增删子节点的那一帧才回退到 arrange 查询。
    let reuse = measured.len() == children.len();
    let mut fallback_sizes: Vec<Size> = Vec::new();
    let mut fallback_items: Vec<FlexItem> = Vec::new();
    if !reuse {
        fallback_sizes.reserve(children.len());
        fallback_items.reserve(children.len());
        for child in children.iter_mut() {
            let item = child.flex();
            let margin = scaled_margin(item, scale);
            let max = inset_size(inner.size(), margin);
            let mut size = cache.size_for_arrange(child.as_mut(), metrics, Constraints::loose(max));
            if item.absolute.is_some() {
                size = resolve_absolute_size(item, inner.size(), size, scale);
            }
            fallback_sizes.push(size);
            fallback_items.push(item);
        }
    }
    let item_of = |index: usize| -> FlexItem {
        if reuse {
            measured[index].1
        } else {
            fallback_items[index]
        }
    };
    let size_of = |index: usize| -> Size {
        if reuse {
            measured[index].0
        } else {
            fallback_sizes[index]
        }
    };
    let order = flex_order(children.len(), subset, item_of);

    // 水平 Flex 的 baseline 对齐：第一遍收集每项首基线（相对自身顶边）。
    // 没有显式基线的控件按 CSS 约定退化为底边加下外边距。只有显式请求
    // `Align::Baseline` 时才分配这张表，其余对齐方式保持零开销。
    let baseline = if axis == Axis::Horizontal && align == Align::Baseline {
        let mut relative = Vec::with_capacity(order.len());
        let mut max_level = 0.0f32;
        for pos in 0..order.len() {
            let idx = order.get(pos);
            let item = item_of(idx);
            let margin = scaled_margin(item, scale);
            let cross = size_of(idx).h;
            let child_baseline = children[idx]
                .baseline_offset(metrics, cross)
                .filter(|value| value.is_finite())
                .unwrap_or(cross + margin.bottom);
            max_level = max_level.max(margin.top + child_baseline);
            relative.push(child_baseline);
        }
        Some((relative, max_level))
    } else {
        None
    };

    // 第一遍：主轴基准 + grow/shrink 权重 + margin 占用。
    let mut base_total = 0.0f32;
    let mut flex_total = 0.0f32;
    let mut margins_total = 0.0f32;
    let mut shrink_total = 0.0f32;
    let mut flow_count = 0usize;

    for pos in 0..order.len() {
        let idx = order.get(pos);
        let item = item_of(idx);
        if item.absolute.is_some() {
            continue;
        }
        let size = size_of(idx);
        flow_count += 1;
        base_total += main_base(axis, size, item);
        if let Some(factor) = grow_factor(axis, item) {
            flex_total += factor;
        }
        margins_total += margin_main_cross(axis, scaled_margin(item, scale)).0;
        shrink_total += finite_shrink(item);
    }

    // 竖直 Flex 的第二遍预扫：主轴高度可能随最终宽度变化。先只对
    // `height: Auto` 的子项询问一次；只有真的返回 `Some` 才建立高度表，
    // 因此所有旧控件仍走原来的零分配快路径。
    //
    // 每项为 `(最终主轴尺寸, 是否由 height_for_width 回填)`：回填高度允许
    // 溢出容器（交给外层滚动/裁切），其余项仍受容器上限钳制。
    let mut adjusted: Option<Vec<(f32, bool)>> = None;
    if axis == Axis::Vertical && order.len() > 0 {
        let mut sizes: Vec<(Size, FlexItem)> = Vec::new();
        let mut backfilled: Vec<bool> = Vec::new();
        for pos in 0..order.len() {
            let idx = order.get(pos);
            let item = item_of(idx);
            if item.absolute.is_some() {
                continue;
            }
            let size = size_of(idx);
            if !matches!(item.height, Dimension::Auto) {
                continue;
            }
            if !children[idx].is_width_dependent_height() {
                continue;
            }
            // 宽高比优先：宽度由主轴高度按比例推导，不再询问 height_for_width。
            if valid_aspect_ratio(item).is_some() {
                continue;
            }
            let margin = scaled_margin(item, scale);
            let (_, m_cross) = margin_main_cross(Axis::Vertical, margin);
            let cross_area = if cross_avail.is_finite() {
                (cross_avail - m_cross).max(0.0)
            } else {
                cross_avail
            };
            let content_cross = size.w;
            let cross = match item.width {
                Dimension::Px(_) | Dimension::Percent(_) => content_cross,
                _ => match align {
                    Align::Stretch => cross_area,
                    _ => content_cross,
                },
            };
            let (_, cross) = clamp_pair(axis, item, main_avail, cross_avail, size.h, cross, scale);
            let width = cross.min(cross_area.max(0.0));
            if !width.is_finite() {
                continue;
            }
            let Some(height) = children[idx].height_for_width(metrics, width.max(0.0), cache)
            else {
                continue;
            };
            let height =
                clamp_axis_content(height, item.min_height, item.max_height, main_avail, scale);
            if sizes.is_empty() {
                sizes.reserve(order.len());
                backfilled = vec![false; order.len()];
                for slot in 0..order.len() {
                    let slot_idx = order.get(slot);
                    sizes.push((size_of(slot_idx), item_of(slot_idx)));
                }
            }
            sizes[pos].0.h = height;
            backfilled[pos] = true;
        }
        if !sizes.is_empty() {
            let finals = resolve_line_main_sizes_with_exempt(
                axis,
                &sizes,
                main_avail,
                gap,
                scale,
                &backfilled,
            );
            adjusted = Some(finals.into_iter().zip(backfilled).collect());
        }
    }

    let gaps = if flow_count > 1 {
        gap * (flow_count - 1) as f32
    } else {
        0.0
    };
    let avail_for_items = (main_avail - margins_total - gaps).max(0.0);
    let mut shrunk: Option<Vec<f32>> = None;
    if adjusted.is_none() && shrink_total > 0.0 && base_total - avail_for_items > 0.01 {
        let mut bases = Vec::with_capacity(order.len());
        let mut shrink_factors = Vec::with_capacity(order.len());
        let mut floors = Vec::with_capacity(order.len());
        for pos in 0..order.len() {
            let idx = order.get(pos);
            let item = item_of(idx);
            if item.absolute.is_some() {
                bases.push(0.0);
                shrink_factors.push(0.0);
                floors.push(0.0);
            } else {
                let size = size_of(idx);
                bases.push(main_base(axis, size, item));
                shrink_factors.push(finite_shrink(item));
                let (min_dim, _) = main_bounds(axis, item);
                floors.push(resolve_bound(min_dim, main_avail, 0.0, scale).max(0.0));
            }
        }
        shrunk = Some(shrink_main_sizes(
            &bases,
            &shrink_factors,
            &floors,
            avail_for_items,
        ));
    }
    let grown = if adjusted.is_none() && shrunk.is_none() && flex_total > 0.0 {
        let mut bases = Vec::with_capacity(order.len());
        let mut grow_factors = Vec::with_capacity(order.len());
        let mut floors = Vec::with_capacity(order.len());
        let mut ceilings = Vec::with_capacity(order.len());
        for pos in 0..order.len() {
            let idx = order.get(pos);
            let item = item_of(idx);
            if item.absolute.is_some() {
                bases.push(0.0);
                grow_factors.push(0.0);
                floors.push(0.0);
                ceilings.push(f32::INFINITY);
            } else {
                bases.push(main_base(axis, size_of(idx), item));
                grow_factors.push(grow_factor(axis, item).unwrap_or(0.0));
                let (floor, ceiling) = resolved_main_bounds(axis, item, main_avail, scale);
                floors.push(floor);
                ceilings.push(ceiling);
            }
        }
        Some(grow_main_sizes(
            &bases,
            &grow_factors,
            &floors,
            &ceilings,
            avail_for_items,
        ))
    } else {
        None
    };

    // **主轴分布**（justify-content）：用"已分配的主轴总长" 算剩余，
    // 再转成"起始偏移 + 额外间距"。
    // **`Justify::Start` 时 offset 与 gap_extra 均为 0** —— 与加该能力前逐像素一致。
    let n = flow_count as f32;
    let mut items_total = 0.0f32;
    for pos in 0..order.len() {
        let idx = order.get(pos);
        let item = item_of(idx);
        if item.absolute.is_some() {
            continue;
        }
        let solved = if let Some(adj) = &adjusted {
            adj[pos].0
        } else if let Some(sizes) = &shrunk {
            sizes[pos]
        } else if let Some(sizes) = &grown {
            sizes[pos]
        } else {
            main_base(axis, size_of(idx), item)
        };
        let keep_backfilled = matches!(&adjusted, Some(adj) if adj[pos].1);
        let final_main = if keep_backfilled {
            solved
        } else {
            let (floor, ceiling) = resolved_main_bounds(axis, item, main_avail, scale);
            solved.max(floor).min(ceiling)
        };
        items_total += final_main;
    }
    let main_used = items_total + margins_total + gaps;
    let free = (main_avail - main_used).max(0.0);
    let free = if free.is_finite() { free } else { 0.0 };
    let (mut cursor, gap_extra) = if n == 0.0 {
        (0.0, 0.0)
    } else {
        match justify {
            Justify::Start => (0.0, 0.0),
            Justify::Center => (free * 0.5, 0.0),
            Justify::End => (free, 0.0),
            // `n == 1` 时退化为 Start（避免 0 除法）
            Justify::SpaceBetween => (0.0, if n > 1.0 { free / (n - 1.0) } else { 0.0 }),
            Justify::SpaceAround => (free / n * 0.5, free / n),
        }
    };
    for pos in 0..order.len() {
        let idx = order.get(pos);
        // **复用 measure 阶段的 flex 参数**（有快照时）：下面算 `main` 用的 `item`
        // 必须与上面算 `fixed_total`/`flex_total` 的那一份**同源** ——
        // 否则 `justify` 的偏移来自一次取值、几何来自另一次取值，
        // 对"`flex()` 是计算出来的"控件就会自相矛盾。
        let item = item_of(idx);
        if item.absolute.is_some() {
            continue;
        }
        let size = size_of(idx);
        let margin = scaled_margin(item, scale);
        let (m_main, m_cross) = margin_main_cross(axis, margin);
        let cross_area = if cross_avail.is_finite() {
            (cross_avail - m_cross).max(0.0)
        } else {
            cross_avail
        };
        let cross_dim = cross_dimension(axis, item);

        // **主轴尺寸直接取 measure 解析好的值**（`measured[idx].0`）。
        //
        // 为什么不再按 `inner`/`scale` 重算：measure 与 arrange 各算一次就会分歧 ——
        // 百分比在 measure 里按"父级给的可用空间"解析，在 arrange 里按容器实际 rect
        // 解析；容器尺寸一旦是内容驱动的（自动高度 + `Align::Center`），
        // 就会"量出 100、摆下 50"（列里留空洞）。现在**测量结果就是唯一事实**。
        let main = if let Some(adj) = &adjusted {
            adj[pos].0
        } else if let Some(sizes) = &shrunk {
            sizes[pos]
        } else if let Some(sizes) = &grown {
            sizes[pos]
        } else {
            main_base(axis, size, item)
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
            Dimension::Auto => match valid_aspect_ratio(item) {
                Some(ratio) => cross_from_main(axis, main, ratio),
                None => match align {
                    Align::Stretch => cross_area,
                    _ => content_cross,
                },
            },
            Dimension::Flex(_) => match align {
                Align::Stretch => cross_area,
                _ => content_cross,
            },
        };

        let cross = if cross.is_finite() { cross } else { 0.0 };
        // **min/max clamp**（默认不改变任何值）。
        // arrange 里也要用**同一个** DPI 缩放：`measured` 存的是已缩放的尺寸，
        // 若这里按未缩放的 min/max 再 clamp 一次，125% 下会被压回逻辑像素值。
        let (main_clamped, cross) =
            clamp_pair(axis, item, main_avail, cross_avail, main, cross, scale);
        let main = match &adjusted {
            Some(adj) if adj[pos].1 => adj[pos].0,
            _ => main_clamped,
        };

        // 水平 Flex 的交叉轴高度也可由宽度决定：按**最终主轴宽**回填。
        // `Stretch` 只增不减（保持“Auto 子项拿满交叉轴”的旧语义）；其余
        // 对齐方式使用回填高度。只有 `Some` 时才绕过 `cross_avail` 上限，
        // 否则保留原来“不溢出交叉轴”的行为。
        let mut backfilled_cross = false;
        let cross = if axis == Axis::Horizontal
            && matches!(item.height, Dimension::Auto)
            && valid_aspect_ratio(item).is_none()
            && main.is_finite()
            && children[idx].is_width_dependent_height()
        {
            if let Some(height) = children[idx].height_for_width(metrics, main.max(0.0), cache) {
                let height = clamp_axis_content(
                    height,
                    item.min_height,
                    item.max_height,
                    cross_avail,
                    scale,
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
        // 交叉轴偏移。竖向 Flex 的交叉轴是水平方向，RTL 下 Start/End 互换。
        let rtl_cross = axis == Axis::Vertical && direction == LayoutDirection::Rtl;
        let cross_off = match align {
            Align::Stretch => 0.0,
            Align::Start => {
                if rtl_cross {
                    (cross_area - cross).max(0.0)
                } else {
                    0.0
                }
            }
            Align::Center => ((cross_area - cross) * 0.5).max(0.0),
            Align::End => {
                if rtl_cross {
                    0.0
                } else {
                    (cross_area - cross).max(0.0)
                }
            }
            Align::Baseline => {
                if axis == Axis::Horizontal {
                    let (relative, max_level) = baseline
                        .as_ref()
                        .expect("baseline offsets are collected for horizontal baseline flex");
                    (max_level - margin.top - relative[pos]).max(0.0)
                } else if rtl_cross {
                    (cross_area - cross).max(0.0)
                } else {
                    0.0
                }
            }
        };
        let child_rect = match axis {
            Axis::Horizontal => {
                let x = match direction {
                    LayoutDirection::Ltr => inner.x + cursor + margin.left,
                    LayoutDirection::Rtl => {
                        let extent = if main_avail.is_finite() {
                            main_avail
                        } else {
                            main_used
                        };
                        inner.x + extent - cursor - main - margin.right
                    }
                };
                Rect::new(x, inner.y + cross_off + margin.top, main, cross)
            }
            Axis::Vertical => Rect::new(
                inner.x + cross_off + margin.left,
                inner.y + cursor + margin.top,
                cross,
                main,
            ),
        };
        let child_rect = relative_rect(item, child_rect, scale);

        cache.stats.arranged += 1;
        children[idx].arrange(child_rect, metrics, cache);
        // `gap_extra` 仅在 SpaceBetween / SpaceAround 下非零。
        cursor += main + m_main + gap + gap_extra;
    }

    if place_absolute {
        for (idx, child) in children.iter_mut().enumerate() {
            let item = item_of(idx);
            if item.absolute.is_none() {
                continue;
            }
            let child_rect =
                absolute_rect(item, size_of(idx), inner, metrics, cache, child.as_mut());
            cache.stats.arranged += 1;
            child.arrange(child_rect, metrics, cache);
        }
    }
}

/// 应用 `FlexItem::relative_offset` 的纯视觉平移。
///
/// 输入矩形必须已经完成测量和 flow 定位；函数不改变尺寸，也不改变兄弟位置。
/// 非有限偏移按 0 处理。Flex 与 Grid 共用这一规则，避免两个容器给出不同解释。
pub(crate) fn relative_rect(item: FlexItem, rect: Rect, scale: f32) -> Rect {
    let (dx, dy) = item.relative_offset;
    if !dx.is_finite() && !dy.is_finite() {
        return rect;
    }
    let scale = if scale.is_finite() {
        scale.max(0.0)
    } else {
        1.0
    };
    Rect::new(
        rect.x + if dx.is_finite() { dx * scale } else { 0.0 },
        rect.y + if dy.is_finite() { dy * scale } else { 0.0 },
        rect.w,
        rect.h,
    )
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

/// 按 `FlexItem::order` 排序后的流内子项下标；相等 order 保持树序。
fn ordered_flow_indices(measured: &[(Size, FlexItem)]) -> Vec<usize> {
    let mut indices: Vec<usize> = measured
        .iter()
        .enumerate()
        .filter(|(_, (_, item))| item.absolute.is_none())
        .map(|(index, _)| index)
        .collect();
    if indices.iter().any(|&index| measured[index].1.order != 0) {
        indices.sort_by_key(|&index| measured[index].1.order);
    }
    indices
}

/// Flex arrange 的视觉遍历顺序；默认路径零分配。
enum FlexOrder<'a> {
    Natural(usize),
    Slice(&'a [usize]),
    Owned(Vec<usize>),
}

impl FlexOrder<'_> {
    fn len(&self) -> usize {
        match self {
            Self::Natural(len) => *len,
            Self::Slice(indices) => indices.len(),
            Self::Owned(indices) => indices.len(),
        }
    }

    fn get(&self, position: usize) -> usize {
        match self {
            Self::Natural(_) => position,
            Self::Slice(indices) => indices[position],
            Self::Owned(indices) => indices[position],
        }
    }
}

fn flex_order<'a>(
    child_count: usize,
    subset: Option<&'a [usize]>,
    item_at: impl Fn(usize) -> FlexItem,
) -> FlexOrder<'a> {
    if let Some(indices) = subset {
        return FlexOrder::Slice(indices);
    }
    let has_order = (0..child_count).any(|index| {
        let item = item_at(index);
        item.absolute.is_none() && item.order != 0
    });
    if !has_order {
        return FlexOrder::Natural(child_count);
    }
    let mut indices: Vec<usize> = (0..child_count)
        .filter(|&index| item_at(index).absolute.is_none())
        .collect();
    indices.sort_by_key(|&index| item_at(index).order);
    FlexOrder::Owned(indices)
}

// ============================ Flex 容器 ============================

/// 计算 wrap 交叉轴的行带起始偏移与额外行间距（`align-content`）。
///
/// `bands` 是各行交叉尺寸，`gap` 是基础行间距，`available` 是交叉轴可用空间。
/// 返回 `(start_offset, extra_gap)`：
/// - `start_offset` 是首行带相对内容盒起点的偏移；
/// - `extra_gap` 是相邻行带之间在 `gap` 之上额外增加的间距。
///
/// `Stretch` 的行带放大由调用方处理，本函数只负责位置分布；剩余空间为负
/// （内容溢出）时全部按 0 处理，不把行带推到内容盒外。
fn align_content_layout(
    align_content: Align,
    justify_content: Justify,
    bands: &[f32],
    gap: f32,
    available: f32,
) -> (f32, f32) {
    if bands.is_empty() || !available.is_finite() {
        return (0.0, 0.0);
    }
    let total: f32 =
        bands.iter().copied().sum::<f32>() + gap * bands.len().saturating_sub(1) as f32;
    let free = (available - total).max(0.0);
    let count = bands.len() as f32;
    match justify_content {
        Justify::SpaceBetween => {
            let extra = if bands.len() > 1 {
                free / (count - 1.0)
            } else {
                0.0
            };
            (0.0, extra)
        }
        // CSS `space-around`：每行两侧各半份，因此首行前也留半份。
        Justify::SpaceAround => {
            let extra = free / count;
            (extra * 0.5, extra)
        }
        Justify::Start | Justify::Center | Justify::End => {
            let start = match align_content {
                Align::Start | Align::Baseline | Align::Stretch => 0.0,
                Align::Center => free * 0.5,
                Align::End => free,
            };
            (start, 0.0)
        }
    }
}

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
    /// 多行 wrap 的交叉轴行带分布（`align-content`）。默认 `Start` = 加该能力前的行为。
    align_content: Align,
    /// 多行 wrap 的交叉轴行带间距分配（`align-content: space-*`）。
    align_content_justify: Justify,
    /// 逻辑布局方向；默认从左到右。
    direction: LayoutDirection,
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
    /// 子项集合或顺序变化时递增，供 [`LayoutCache`] 判断能否复用测量结果。
    version: u64,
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
            align_content: Align::Start,
            align_content_justify: Justify::Start,
            direction: LayoutDirection::Ltr,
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
            version: 0,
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
            return sanitize_padding(fixed);
        }
        let base = self.scaled_padding.unwrap_or(self.padding);
        let scale = finite_or_zero(scale);
        sanitize_padding(Edges {
            left: base.left * scale,
            top: base.top * scale,
            right: base.right * scale,
            bottom: base.bottom * scale,
        })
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
            return finite_or_zero(fixed);
        }
        finite_or_zero(self.scaled_gap.unwrap_or(self.gap) * finite_or_zero(scale))
    }

    /// **按容器主轴可用宽度分行**（纯函数，不碰 `self`）。
    ///
    /// 返回：`(lines, heights, main_total, cross_total)`。
    /// * `lines`：每行的子项下标；
    /// * `heights`：每行高度 = 该行子项**交叉轴尺寸的最大值**；
    /// * `main_total`：全部行中**最宽那行**的主轴长度；
    /// * `cross_total`：`Σ行高 + gap × (行数 - 1)`。
    ///
    /// 分行使用每个子项的**假想主轴尺寸**（`basis` / 固定尺寸 / 内容尺寸），
    /// 不考虑 grow 因子 —— 否则“每行能放几项”与“行内如何分配剩余空间”
    /// 会互相依赖。分行完成后，`flex_arrange_with` 仍会在**本行剩余空间**内
    /// 按 grow / shrink 调整最终尺寸，因此 flex 子项不会越出行宽。
    fn wrap_lines_of(
        axis: Axis,
        measured: &[(Size, FlexItem)],
        main_max: f32,
        gap: f32,
        scale: f32,
    ) -> (Vec<Vec<usize>>, Vec<f32>, f32, f32) {
        let mut lines: Vec<Vec<usize>> = Vec::new();
        let mut heights: Vec<f32> = Vec::new();
        let mut cur: Vec<usize> = Vec::new();
        let mut cur_main = 0.0f32;
        let mut cur_cross = 0.0f32;
        let mut max_main = 0.0f32;

        for i in ordered_flow_indices(measured) {
            let (size, item) = measured[i];
            let (m, c) = match axis {
                Axis::Horizontal => (size.w, size.h),
                Axis::Vertical => (size.h, size.w),
            };
            let margin = scaled_margin(item, scale);
            let (m_main, m_cross) = margin_main_cross(axis, margin);
            let outer_main = m + m_main;
            let outer_cross = c + m_cross;
            // 行内已有子项时才需要 gap；换行后重新从 0 累加。
            let extra = if cur.is_empty() { 0.0 } else { gap };
            if !cur.is_empty() && cur_main + extra + outer_main > main_max {
                max_main = max_main.max(cur_main);
                lines.push(std::mem::take(&mut cur));
                heights.push(cur_cross);
                cur_main = 0.0;
                cur_cross = 0.0;
            }
            cur_main += if cur.is_empty() {
                outer_main
            } else {
                gap + outer_main
            };
            cur_cross = cur_cross.max(outer_cross);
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
        gap: f32,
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
            // 行内 grow/shrink 会改变最终主轴宽；文本回填必须按**最终宽度**询问。
            let line_items: Vec<(Size, FlexItem)> =
                indices.iter().map(|&idx| measured[idx]).collect();
            let final_mains = resolve_line_main_sizes(axis, &line_items, main_max, gap, scale);
            let mut line_h = 0.0f32;
            for (pos, &idx) in indices.iter().enumerate() {
                let (size, item) = measured[idx];
                let margin = scaled_margin(item, scale);
                let (_, m_cross) = margin_main_cross(axis, margin);
                let mut cross = size.h;
                if matches!(item.height, Dimension::Auto) {
                    if let Some(ratio) = valid_aspect_ratio(item) {
                        // 宽高比优先：高度由最终宽度推导。
                        cross = clamp_axis_content(
                            cross_from_main(axis, final_mains[pos], ratio),
                            item.min_height,
                            item.max_height,
                            f32::INFINITY,
                            scale,
                        );
                        if (measured[idx].0.h - cross).abs() > 0.01 {
                            measured[idx].0.h = cross;
                            changed = true;
                        }
                    } else if children[idx].is_width_dependent_height() {
                        let width = clamp_axis(
                            final_mains[pos],
                            item.min_width,
                            item.max_width,
                            main_max,
                            scale,
                        );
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
                }
                line_h = line_h.max(cross + m_cross);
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
        let scale = metrics.scale();
        let (lines, mut heights, main_total, mut cross_total) =
            Self::wrap_lines_of(self.axis, &self.measured, main_max, gap, scale);

        if self.axis == Axis::Horizontal {
            let (changed, width_dependent) = Self::backfill_wrap_line_heights(
                self.axis,
                self.align_items,
                main_max,
                gap,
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
                        || valid_aspect_ratio(item).is_some()
                    {
                        continue;
                    }
                    let margin = scaled_margin(item, scale);
                    let (_, m_cross) = margin_main_cross(Axis::Vertical, margin);
                    let cross_area = (column_width - m_cross).max(0.0);
                    let width = if matches!(item.width, Dimension::Auto)
                        && self.align_items == Align::Stretch
                    {
                        cross_area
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
                Self::wrap_lines_of(self.axis, &self.measured, main_max, gap, scale);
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
            Self::wrap_lines_of(self.axis, &self.measured, main_max, gap, scale);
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
                Some(self.axis),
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
                Self::wrap_lines_of(self.axis, &self.measured, inner_w, gap, scale);
            let mut measured = self.measured.clone();
            let _ = Self::backfill_wrap_line_heights(
                self.axis,
                self.align_items,
                inner_w,
                gap,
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

        let height = match self.axis {
            Axis::Horizontal => {
                let mains =
                    resolve_line_main_sizes(Axis::Horizontal, &self.measured, inner_w, gap, scale);
                let mut cross_max = 0.0f32;
                for (idx, child) in self.children.iter_mut().enumerate() {
                    let (size, item) = self.measured[idx];
                    if item.absolute.is_some() {
                        continue;
                    }
                    let margin = scaled_margin(item, scale);
                    let (_, m_cross) = margin_main_cross(Axis::Horizontal, margin);
                    let (main, _) = clamp_pair(
                        Axis::Horizontal,
                        item,
                        inner_w,
                        f32::INFINITY,
                        mains.get(idx).copied().unwrap_or(size.w),
                        size.h,
                        scale,
                    );
                    let mut cross = size.h;
                    if matches!(item.height, Dimension::Auto) {
                        if let Some(ratio) = valid_aspect_ratio(item) {
                            cross = clamp_axis_content(
                                cross_from_main(Axis::Horizontal, main, ratio),
                                item.min_height,
                                item.max_height,
                                f32::INFINITY,
                                scale,
                            );
                        } else if child.is_width_dependent_height() {
                            if let Some(value) =
                                child.height_for_width(metrics, main.max(0.0), cache)
                            {
                                cross = clamp_axis_content(
                                    value,
                                    item.min_height,
                                    item.max_height,
                                    f32::INFINITY,
                                    scale,
                                );
                            }
                        }
                    }
                    cross_max = cross_max.max(cross + m_cross);
                }
                padding.vertical() + cross_max
            }
            Axis::Vertical => {
                let flow_count = self
                    .measured
                    .iter()
                    .filter(|(_, item)| item.absolute.is_none())
                    .count();
                let gaps = gap * flow_count.saturating_sub(1) as f32;
                let mut main_total = 0.0f32;
                for (idx, child) in self.children.iter_mut().enumerate() {
                    let (size, item) = self.measured[idx];
                    if item.absolute.is_some() {
                        continue;
                    }
                    let margin = scaled_margin(item, scale);
                    let (m_main, m_cross) = margin_main_cross(Axis::Vertical, margin);
                    let cross_area = (inner_w - m_cross).max(0.0);
                    let width = if matches!(item.width, Dimension::Auto) {
                        match valid_aspect_ratio(item) {
                            Some(ratio) => cross_from_main(Axis::Vertical, size.h, ratio),
                            None if self.align_items == Align::Stretch => cross_area,
                            None => size.w,
                        }
                    } else {
                        size.w
                    };
                    let width = clamp_axis(width, item.min_width, item.max_width, inner_w, scale);
                    let mut main = size.h;
                    if matches!(item.height, Dimension::Auto) {
                        if let Some(ratio) = valid_aspect_ratio(item) {
                            main = main_from_cross(Axis::Vertical, width, ratio);
                        } else if child.is_width_dependent_height() {
                            if let Some(value) =
                                child.height_for_width(metrics, width.max(0.0), cache)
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
                    }
                    main_total += main + m_main;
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
            let margin = scaled_margin(item, scale);
            let child_max = inset_size(inner_max, margin);
            let content = cache.measure(child.as_mut(), metrics, Constraints::loose(child_max));
            let size = if item.absolute.is_some() {
                resolve_absolute_size(item, inner_max, content, scale)
            } else {
                resolve_item_size(self.axis, item, inner_max, content, scale)
            };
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

        // 宽高比子项在行内 grow/shrink 后交叉轴尺寸会变化；行带必须容纳
        // 最终尺寸，否则 `flex_arrange_with` 的容器上限会把比例压回去。
        let mut bands = heights;
        for (line, indices) in lines.iter().enumerate() {
            if indices.is_empty() {
                continue;
            }
            let line_items: Vec<(Size, FlexItem)> =
                indices.iter().map(|&idx| self.measured[idx]).collect();
            let mains = resolve_line_main_sizes(self.axis, &line_items, main_max, gap, scale);
            let mut band = bands.get(line).copied().unwrap_or(0.0);
            for (pos, &idx) in indices.iter().enumerate() {
                let item = self.measured[idx].1;
                if !matches!(cross_dimension(self.axis, item), Dimension::Auto) {
                    continue;
                }
                let Some(ratio) = valid_aspect_ratio(item) else {
                    continue;
                };
                let margin = scaled_margin(item, scale);
                let (_, m_cross) = margin_main_cross(self.axis, margin);
                let (min_dim, max_dim) = match self.axis {
                    Axis::Horizontal => (item.min_height, item.max_height),
                    Axis::Vertical => (item.min_width, item.max_width),
                };
                let derived = clamp_axis_content(
                    cross_from_main(self.axis, mains[pos], ratio),
                    min_dim,
                    max_dim,
                    f32::INFINITY,
                    scale,
                );
                band = band.max(derived + m_cross);
            }
            if let Some(slot) = bands.get_mut(line) {
                *slot = band;
            }
        }

        // 把最新分行写回字段：下次同宽 measure 若命中缓存，这里保持与 arrange 一致。
        self.wrap_lines = lines;
        self.wrap_line_heights = bands;

        // 交叉轴行带分布（`align-content`）。`Stretch` 把剩余空间均分给行带；
        // 其余模式只平移起点，行带尺寸不变。
        let cross_available = match self.axis {
            Axis::Horizontal => inner.h,
            Axis::Vertical => inner.w,
        };
        let mut bands = self.wrap_line_heights.clone();
        if self.align_content == Align::Stretch && !bands.is_empty() {
            let total: f32 =
                bands.iter().copied().sum::<f32>() + gap * bands.len().saturating_sub(1) as f32;
            let free = (cross_available - total).max(0.0);
            let share = free / bands.len() as f32;
            for band in &mut bands {
                *band += share;
            }
            self.wrap_line_heights = bands.clone();
        }
        let (content_start, extra_gap) = align_content_layout(
            self.align_content,
            self.align_content_justify,
            &bands,
            gap,
            cross_available,
        );

        // 逐行摆放：拆分借用（children 需 &​mut，measured 需 &）。
        let Self {
            children,
            measured,
            align_items,
            justify_content,
            direction,
            wrap_lines,
            wrap_line_heights,
            ..
        } = self;
        let mut cursor = 0.0f32;
        for (line, indices) in wrap_lines.iter().enumerate() {
            let h = wrap_line_heights.get(line).copied().unwrap_or(0.0);
            let sub = match self.axis {
                // 横向 wrap：每一行是一条水平带。
                Axis::Horizontal => {
                    Rect::new(inner.x, inner.y + content_start + cursor, inner.w, h)
                }
                // 纵向 wrap：每一列是一条竖带。
                Axis::Vertical => {
                    let x = match direction {
                        LayoutDirection::Ltr => inner.x + content_start + cursor,
                        LayoutDirection::Rtl => inner.x + inner.w - content_start - cursor - h,
                    };
                    Rect::new(x, inner.y, h, inner.h)
                }
            };
            // 行内允许 flex 子项吃本行剩余空间：分行按内容/基准宽完成，
            // 行内 grow 不会让内容越过行宽（只填满剩余空间）。
            flex_arrange_impl(
                self.axis,
                Edges::ZERO,
                gap,
                *align_items,
                *justify_content,
                *direction,
                children,
                sub,
                metrics,
                cache,
                measured,
                Some(indices.as_slice()),
                false,
            );
            cursor += h + gap + extra_gap;
        }

        for (idx, child) in children.iter_mut().enumerate() {
            let (size, item) = measured[idx];
            if item.absolute.is_none() {
                continue;
            }
            let child_rect = absolute_rect(item, size, inner, metrics, cache, child.as_mut());
            cache.stats.arranged += 1;
            child.arrange(child_rect, metrics, cache);
        }
    }

    /// 设置**交叉轴对齐**（`align-items`）。
    ///
    /// 默认 `Align::Stretch`（Auto 子项拿满交叉轴）。
    /// `Align::Baseline` 在水平 Flex 中按子控件首基线对齐；无基线控件按
    /// 底边（含下外边距）参与对齐。竖向 Flex 与 `align_content` 中该值
    /// 退化为 `Align::Start`。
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

    /// 设置 Flex 逻辑布局方向。
    ///
    /// `Horizontal` 主轴在 RTL 下从右向左排；`Vertical` 的交叉轴
    /// （水平方向）将 `Align::Start` / `Align::End` 与 wrap 列顺序镜像。
    /// 组件树顺序与测量尺寸不因方向改变。
    pub fn direction(mut self, direction: LayoutDirection) -> Self {
        self.direction = direction;
        self
    }

    /// 设置**多行 wrap 的交叉轴行带分布**（`align-content`）。
    ///
    /// 只在 [`Flex::wrap`] 开启且交叉轴有剩余空间时生效：
    /// - `Start`（默认）/`Center`/`End`：整组行带贴起点/居中/贴终点；
    /// - `Stretch`：剩余空间平均分给各行带（行带变高，行内 `align-items`
    ///   仍按行带生效）。
    ///
    /// `SpaceBetween`/`SpaceAround` 用 [`Flex::align_content_justify`] 表达。
    pub fn align_content(mut self, align: Align) -> Self {
        self.align_content = align;
        self
    }

    /// 设置多行 wrap 的行间距分配（`align-content: space-between/around`）。
    ///
    /// `Start`/`Center`/`End` 与 [`Flex::align_content`] 组合决定整组位置；
    /// `SpaceBetween`/`SpaceAround` 在此之上把剩余空间分到行间。
    pub fn align_content_justify(mut self, justify: Justify) -> Self {
        self.align_content_justify = justify;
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
        self.version = self.version.wrapping_add(1);
        self
    }

    /// 追加子控件（就地修改，用于动态增删）。
    pub fn push_boxed(&mut self, child: Box<dyn Widget>) {
        self.children.push(child);
        self.version = self.version.wrapping_add(1);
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
        self.version = self.version.wrapping_add(1);
        Some(&mut self.children)
    }

    fn children_mut_for_traversal(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
        Some(&mut self.children)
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
        self.measured_inner = natural_inner_size(
            self.axis,
            &self.measured,
            self.gap_for(metrics.scale()),
            metrics.scale(),
        );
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

    fn min_content_size(&mut self, metrics: &dyn TextMetrics, cache: &mut LayoutCache) -> Size {
        cache.with_intrinsic(|cache| {
            let scale = metrics.scale();
            let gap = self.gap_for(scale);
            let inner_max = Size::new(f32::INFINITY, f32::INFINITY);
            let mut main_sum = 0.0f32;
            let mut main_max = 0.0f32;
            let mut cross_max = 0.0f32;
            let mut flow_count = 0usize;
            for child in self.children.iter_mut() {
                let item = child.flex();
                if item.absolute.is_some() {
                    continue;
                }
                let natural = child.min_content_size(metrics, cache);
                let size = resolve_item_size(self.axis, item, inner_max, natural, scale);
                let margin = scaled_margin(item, scale);
                let (m_main, m_cross) = margin_main_cross(self.axis, margin);
                let (m, c) = match self.axis {
                    Axis::Horizontal => (size.w, size.h),
                    Axis::Vertical => (size.h, size.w),
                };
                flow_count += 1;
                main_sum += m + m_main;
                main_max = main_max.max(m + m_main);
                cross_max = cross_max.max(c + m_cross);
            }
            let main = if self.wrap {
                main_max
            } else {
                main_sum
                    + if flow_count > 1 {
                        gap * (flow_count - 1) as f32
                    } else {
                        0.0
                    }
            };
            let padding = self.padding_for(scale);
            match self.axis {
                Axis::Horizontal => {
                    Size::new(main + padding.horizontal(), cross_max + padding.vertical())
                }
                Axis::Vertical => {
                    Size::new(cross_max + padding.horizontal(), main + padding.vertical())
                }
            }
        })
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
            rebase_percent_sizes(
                &mut self.measured,
                inner.size(),
                scale,
                true,
                true,
                Some(self.axis),
            );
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
        flex_arrange_with_direction(
            self.axis,
            self.padding_for(metrics.scale()),
            self.gap_for(metrics.scale()),
            self.align_items,
            self.justify_content,
            self.direction,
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
        seen_widths: Vec<f32>,
    }

    impl HeightByWidth {
        fn new(id: &'static str, measured: Size) -> Self {
            Self {
                id,
                measured,
                item: FlexItem::default(),
                rect: Rect::ZERO,
                seen_widths: Vec::new(),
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
            self.seen_widths.push(width);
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

        fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
            Some(self)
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

    #[test]
    fn grow_max_cap_uses_final_width_for_height_backfill() {
        let mut capped = FlexItem::NO_LIMITS;
        capped.width = Dimension::Flex(1.0);
        capped.max_width = Dimension::Px(50.0);
        let mut probe = HeightByWidth::new("probe", Size::new(40.0, 10.0));
        probe.item = FlexItem::NO_LIMITS;
        probe.item.width = Dimension::Flex(1.0);
        let mut flex = Flex::row("row")
            .align(Align::Start)
            .push(Box::new(Box1::new("capped", 20.0, 10.0).with_item(capped)))
            .push(Box::new(probe));

        let rects = layout(&mut flex, 200.0, 100.0);
        assert_eq!(rects[0], Rect::new(0.0, 0.0, 50.0, 10.0));
        assert_eq!(rects[1], Rect::new(50.0, 0.0, 150.0, 20.0));
        let probe = flex.children_mut().unwrap()[1]
            .as_any_mut()
            .and_then(|any| any.downcast_mut::<HeightByWidth>())
            .expect("probe widget must support downcast");
        assert!(!probe.seen_widths.is_empty());
        assert!(
            probe
                .seen_widths
                .iter()
                .all(|width| (width - 150.0).abs() <= 0.01),
            "measure 与 arrange 的 height_for_width 都必须收到最终 grow 宽度 150：{:?}",
            probe.seen_widths
        );
    }

    #[test]
    fn vertical_backfill_can_overflow_with_a_grow_sibling() {
        let mut grow = FlexItem::NO_LIMITS;
        grow.height = Dimension::Flex(1.0);
        let mut flex = Flex::column("col")
            .push(Box::new(HeightByWidth::new(
                "wrapped",
                Size::new(100.0, 10.0),
            )))
            .push(Box::new(Box1::new("grow", 100.0, 10.0).with_item(grow)));

        let rects = layout(&mut flex, 100.0, 50.0);
        assert_eq!(
            rects[0].h, 60.0,
            "回填高度允许溢出容器，不得被 grow 分配或容器上限截断"
        );
        assert_eq!(rects[1].y, 60.0);
        assert_eq!(rects[1].h, 0.0, "已溢出时 grow 子项没有额外空间");
    }
}

#[cfg(test)]
mod flex_item_tests {
    use super::*;
    use crate::widget::Constraints;
    use crate::{AbsolutePlacement, Size, TextStyle};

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
        baseline: Option<f32>,
    }
    impl Box1 {
        fn new(id: &'static str, w: f32, h: f32) -> Self {
            Self {
                id,
                size: Size::new(w, h),
                rect: Rect::ZERO,
                item: FlexItem::default(),
                baseline: None,
            }
        }

        fn with_item(mut self, item: FlexItem) -> Self {
            self.item = item;
            self
        }

        fn with_baseline(mut self, baseline: f32) -> Self {
            self.baseline = Some(baseline);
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
        fn baseline_offset(&self, _m: &dyn TextMetrics, _height: f32) -> Option<f32> {
            self.baseline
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

    fn layout(flex: &mut Flex, w: f32, h: f32) -> Vec<Rect> {
        let mut cache = LayoutCache::new();
        let m = ScaledMetrics(1.0);
        let _ = cache.measure(flex, &m, Constraints::tight(Size::new(w, h)));
        flex.arrange(Rect::from_size(Size::new(w, h)), &m, &mut cache);
        let mut out = Vec::new();
        for c in flex.children_mut().unwrap_or(&mut Vec::new()).iter_mut() {
            out.push(c.rect());
        }
        out
    }

    fn grow_item(axis: Axis, factor: f32) -> FlexItem {
        let mut item = FlexItem::NO_LIMITS;
        match axis {
            Axis::Horizontal => item.width = Dimension::Flex(factor),
            Axis::Vertical => item.height = Dimension::Flex(factor),
        }
        item
    }

    fn layout_scaled(flex: &mut Flex, w: f32, h: f32, scale: f32) -> Vec<Rect> {
        let mut cache = LayoutCache::new();
        let m = ScaledMetrics(scale);
        let _ = cache.measure(flex, &m, Constraints::tight(Size::new(w, h)));
        flex.arrange(Rect::from_size(Size::new(w, h)), &m, &mut cache);
        let mut out = Vec::new();
        for c in flex.children_mut().unwrap_or(&mut Vec::new()).iter_mut() {
            out.push(c.rect());
        }
        out
    }

    #[test]
    fn order_changes_visual_position_not_tree_identity() {
        let mut f = Flex::row("row")
            .push(Box::new(
                Box1::new("a", 20.0, 10.0).with_item(FlexItem::NO_LIMITS.order(2)),
            ))
            .push(Box::new(
                Box1::new("b", 20.0, 10.0).with_item(FlexItem::NO_LIMITS.order(0)),
            ))
            .push(Box::new(
                Box1::new("c", 20.0, 10.0).with_item(FlexItem::NO_LIMITS.order(1)),
            ));
        let rects = layout(&mut f, 200.0, 100.0);
        assert_eq!(rects[1].x, 0.0, "order=0 的 b 应最先落位");
        assert_eq!(rects[2].x, 20.0, "order=1 的 c 应排第二");
        assert_eq!(rects[0].x, 40.0, "order=2 的 a 应排最后");
        let ids: Vec<&str> = f.children().iter().map(|child| child.id()).collect();
        assert_eq!(ids, ["a", "b", "c"], "order 不得重排组件树身份顺序");
    }

    #[test]
    fn equal_order_preserves_tree_order() {
        let mut f = Flex::row("row")
            .push(Box::new(
                Box1::new("a", 20.0, 10.0).with_item(FlexItem::NO_LIMITS.order(1)),
            ))
            .push(Box::new(
                Box1::new("b", 20.0, 10.0).with_item(FlexItem::NO_LIMITS.order(0)),
            ))
            .push(Box::new(
                Box1::new("c", 20.0, 10.0).with_item(FlexItem::NO_LIMITS.order(1)),
            ))
            .push(Box::new(
                Box1::new("d", 20.0, 10.0).with_item(FlexItem::NO_LIMITS.order(0)),
            ));
        let rects = layout(&mut f, 200.0, 100.0);
        assert_eq!(rects[1].x, 0.0, "order=0 中树序靠前的 b 先排");
        assert_eq!(rects[3].x, 20.0, "order=0 中树序靠后的 d 后排");
        assert_eq!(rects[0].x, 40.0, "order=1 中树序靠前的 a 先排");
        assert_eq!(rects[2].x, 60.0, "order=1 中树序靠后的 c 后排");
    }

    #[test]
    fn rtl_row_mirrors_main_axis_and_justify() {
        let build = |justify| {
            Flex::row("row")
                .direction(LayoutDirection::Rtl)
                .justify(justify)
                .gap(10.0)
                .push(Box::new(Box1::new("a", 20.0, 10.0)))
                .push(Box::new(Box1::new("b", 20.0, 10.0)))
                .push(Box::new(Box1::new("c", 20.0, 10.0)))
        };

        let mut start = build(Justify::Start);
        let rects = layout(&mut start, 100.0, 30.0);
        assert_eq!(rects[0].x, 80.0, "RTL Start 应贴右边缘");
        assert_eq!(rects[1].x, 50.0);
        assert_eq!(rects[2].x, 20.0);

        let mut end = build(Justify::End);
        let rects = layout(&mut end, 100.0, 30.0);
        assert_eq!(rects[0].x, 60.0, "RTL End 应把整组推到左侧");
        assert_eq!(rects[1].x, 30.0);
        assert_eq!(rects[2].x, 0.0);
    }

    #[test]
    fn rtl_row_keeps_physical_margins_and_grow_fill() {
        let mut first = FlexItem::NO_LIMITS;
        first.margin = Edges {
            left: 2.0,
            right: 3.0,
            top: 1.0,
            bottom: 0.0,
        };
        let mut second = FlexItem::NO_LIMITS;
        second.width = Dimension::Flex(1.0);
        let mut f = Flex::row("row")
            .direction(LayoutDirection::Rtl)
            .gap(4.0)
            .push(Box::new(Box1::new("a", 20.0, 10.0).with_item(first)))
            .push(Box::new(Box1::new("b", 20.0, 10.0).with_item(second)));
        let rects = layout(&mut f, 100.0, 30.0);
        assert_eq!(rects[0].x, 77.0, "右侧 3px margin 计入 RTL 起点");
        assert_eq!(rects[0].y, 1.0);
        assert_eq!(rects[1].x, 0.0, "grow 子项应填满剩余左侧空间");
        assert_eq!(rects[1].w, 71.0);
    }

    #[test]
    fn direction_rtl_mirrors_vertical_cross_axis_alignment() {
        let build = |align| {
            Flex::column("col")
                .direction(LayoutDirection::Rtl)
                .align(align)
                .push(Box::new(Box1::new("a", 20.0, 10.0)))
                .push(Box::new(Box1::new("b", 30.0, 15.0)))
        };

        let mut start = build(Align::Start);
        let rects = layout(&mut start, 100.0, 60.0);
        assert_eq!(rects[0].x, 80.0, "RTL 竖向 Flex 的 Start 在右");
        assert_eq!(rects[1].x, 70.0);
        assert_eq!(rects[0].y, 0.0);
        assert_eq!(rects[1].y, 10.0);

        let mut end = build(Align::End);
        let rects = layout(&mut end, 100.0, 60.0);
        assert_eq!(rects[0].x, 0.0, "RTL 竖向 Flex 的 End 在左");
        assert_eq!(rects[1].x, 0.0);
    }

    #[test]
    fn wrap_uses_visual_order_and_preserves_line_subset_indices() {
        let mut f = Flex::row("r")
            .wrap(true)
            .push(Box::new(
                Box1::new("a", 20.0, 10.0).with_item(FlexItem::NO_LIMITS.order(2)),
            ))
            .push(Box::new(
                Box1::new("b", 20.0, 10.0).with_item(FlexItem::NO_LIMITS.order(0)),
            ))
            .push(Box::new(
                Box1::new("c", 20.0, 10.0).with_item(FlexItem::NO_LIMITS.order(1)),
            ));
        let rects = layout(&mut f, 50.0, 100.0);
        assert_eq!(f.wrap_lines, vec![vec![1, 2], vec![0]]);
        assert_eq!((rects[1].x, rects[1].y), (0.0, 0.0));
        assert_eq!((rects[2].x, rects[2].y), (20.0, 0.0));
        assert_eq!((rects[0].x, rects[0].y), (0.0, 10.0));
    }

    #[test]
    fn rtl_wrap_mirrors_rows_and_vertical_columns() {
        let mut row = Flex::row("r")
            .direction(LayoutDirection::Rtl)
            .wrap(true)
            .gap(5.0)
            .push(Box::new(Box1::new("a", 20.0, 10.0)))
            .push(Box::new(Box1::new("b", 20.0, 10.0)))
            .push(Box::new(Box1::new("c", 20.0, 10.0)));
        let rects = layout(&mut row, 55.0, 100.0);
        assert_eq!(row.wrap_lines, vec![vec![0, 1], vec![2]]);
        assert_eq!((rects[0].x, rects[0].y), (35.0, 0.0));
        assert_eq!((rects[1].x, rects[1].y), (10.0, 0.0));
        assert_eq!((rects[2].x, rects[2].y), (35.0, 15.0));

        let mut column = Flex::column("c")
            .direction(LayoutDirection::Rtl)
            .wrap(true)
            .gap(5.0)
            .push(Box::new(Box1::new("a", 20.0, 20.0)))
            .push(Box::new(Box1::new("b", 20.0, 20.0)))
            .push(Box::new(Box1::new("c", 20.0, 20.0)));
        let rects = layout(&mut column, 100.0, 45.0);
        assert_eq!(column.wrap_lines, vec![vec![0, 1], vec![2]]);
        assert_eq!((rects[0].x, rects[0].y), (80.0, 0.0));
        assert_eq!((rects[1].x, rects[1].y), (80.0, 25.0));
        assert_eq!((rects[2].x, rects[2].y), (55.0, 0.0));
    }

    #[test]
    fn absolute_item_is_unaffected_by_order_and_rtl() {
        let absolute = FlexItem::NO_LIMITS
            .absolute(AbsolutePlacement::new().left(4.0).top(6.0))
            .order(-100);
        let mut f = Flex::row("row")
            .direction(LayoutDirection::Rtl)
            .push(Box::new(
                Box1::new("a", 20.0, 10.0).with_item(FlexItem::NO_LIMITS.order(1)),
            ))
            .push(Box::new(Box1::new("abs", 10.0, 5.0).with_item(absolute)))
            .push(Box::new(
                Box1::new("b", 20.0, 10.0).with_item(FlexItem::NO_LIMITS.order(0)),
            ));
        let rects = layout(&mut f, 100.0, 30.0);
        assert_eq!((rects[1].x, rects[1].y), (4.0, 6.0));
        assert_eq!(rects[2].x, 80.0, "流内 order=0 的 b 仍在 RTL 起点");
        assert_eq!(rects[0].x, 60.0, "流内 order=1 的 a 排在其后");
    }

    #[test]
    fn baseline_alignment_matches_first_baselines_and_falls_back_to_margin_bottom() {
        let mut a = FlexItem::NO_LIMITS;
        a.margin = Edges {
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
            left: 0.0,
        };
        let mut b = FlexItem::NO_LIMITS;
        b.margin = Edges {
            top: 5.0,
            right: 0.0,
            bottom: 2.0,
            left: 0.0,
        };
        let mut c = FlexItem::NO_LIMITS;
        c.margin = Edges {
            top: 2.0,
            right: 0.0,
            bottom: 3.0,
            left: 0.0,
        };
        let mut f = Flex::row("row")
            .align(Align::Baseline)
            .push(Box::new(
                Box1::new("a", 20.0, 40.0).with_item(a).with_baseline(30.0),
            ))
            .push(Box::new(
                Box1::new("b", 20.0, 20.0).with_item(b).with_baseline(10.0),
            ))
            .push(Box::new(Box1::new("c", 20.0, 15.0).with_item(c)));
        let rects = layout(&mut f, 100.0, 60.0);
        assert_eq!(rects[0].y, 0.0);
        assert_eq!(rects[0].y + 30.0, 30.0, "a 的首基线");
        assert_eq!(rects[1].y, 20.0, "b 的顶边含 5px margin");
        assert_eq!(rects[1].y + 10.0, 30.0, "b 的首基线应与 a 对齐");
        assert_eq!(rects[2].y, 12.0, "无基线项按底边含下 margin 对齐");
        assert_eq!(rects[2].y + rects[2].h + 3.0, 30.0);
    }

    #[test]
    fn order_and_rtl_scale_margins_and_gap_with_dpi() {
        let mut a = FlexItem::NO_LIMITS;
        a.margin = Edges {
            left: 2.0,
            right: 3.0,
            top: 0.0,
            bottom: 0.0,
        };
        let mut f = Flex::row("row")
            .direction(LayoutDirection::Rtl)
            .gap(8.0)
            .push(Box::new(Box1::new("a", 20.0, 10.0).with_item(a)))
            .push(Box::new(
                Box1::new("b", 20.0, 10.0).with_item(FlexItem::NO_LIMITS.order(-1)),
            ));
        let rects = layout_with(&mut f, 1.25);
        assert_eq!(
            rects[1].x, 180.0,
            "order=-1 的 b 先落在 RTL 起点，margin 为 0"
        );
        assert_eq!(rects[0].x, 146.25, "a 的右侧 margin 与 gap 均按 1.25 缩放");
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
    fn relative_offset_moves_only_the_final_flex_rect() {
        let mut flex = Flex::row("row")
            .align(Align::Start)
            .push(Box::new(Box1::new("a", 20.0, 10.0)))
            .push(Box::new(
                Box1::new("b", 20.0, 10.0)
                    .with_item(FlexItem::default().relative_offset(5.0, -3.0)),
            ))
            .push(Box::new(Box1::new("c", 20.0, 10.0)));
        let rects = layout_with(&mut flex, 1.25);
        assert_eq!(rects[1].x, 20.0 + 5.0 * 1.25);
        assert_eq!(rects[1].y, -3.0 * 1.25);
        assert_eq!(rects[2].x, 40.0, "relative offset 不得推动兄弟 flow");
        assert_eq!(rects[1].w, 20.0);
        assert_eq!(rects[1].h, 10.0);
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

    #[test]
    fn basis_is_used_as_grow_base() {
        let fixed = FlexItem::NO_LIMITS.basis(Dimension::Px(40.0));
        let mut grow = FlexItem::NO_LIMITS;
        grow.basis = Dimension::Px(40.0);
        grow.width = Dimension::Flex(1.0);

        let mut f = Flex::row("row")
            .push(Box::new(Box1::new("a", 10.0, 10.0).with_item(fixed)))
            .push(Box::new(Box1::new("b", 10.0, 10.0).with_item(grow)));
        let rects = layout(&mut f, 200.0, 100.0);
        assert_eq!(rects[0].w, 40.0, "固定 basis 应作为主轴尺寸");
        assert_eq!(rects[1].x, 40.0);
        assert_eq!(
            rects[1].w, 160.0,
            "grow 应在 basis 之上分配剩余空间：40 + (200 - 80)"
        );
    }

    #[test]
    fn shrink_respects_floors_and_zero_shrink_overflows() {
        let mut shrinkable = FlexItem::NO_LIMITS;
        shrinkable.shrink = 1.0;
        let mut f = Flex::row("row")
            .push(Box::new(Box1::new("a", 120.0, 10.0).with_item(shrinkable)))
            .push(Box::new(Box1::new("b", 120.0, 10.0).with_item(shrinkable)));
        let rects = layout(&mut f, 200.0, 100.0);
        assert_eq!(rects[0].w, 100.0);
        assert_eq!(rects[1].x, 100.0);
        assert_eq!(rects[1].w, 100.0);

        // 不可收缩：保持历史溢出行为。
        let mut f = Flex::row("row")
            .push(Box::new(Box1::new("a", 120.0, 10.0)))
            .push(Box::new(Box1::new("b", 120.0, 10.0)));
        let rects = layout(&mut f, 200.0, 100.0);
        assert_eq!(rects[0].w, 120.0);
        assert_eq!(rects[1].w, 120.0);
        assert!(rects[1].right() > 200.0);
    }

    #[test]
    fn shrink_never_goes_below_min_width() {
        let mut a = FlexItem::NO_LIMITS;
        a.shrink = 1.0;
        a.min_width = Dimension::Px(130.0);
        let mut b = FlexItem::NO_LIMITS;
        b.shrink = 1.0;
        b.min_width = Dimension::Px(60.0);
        let mut f = Flex::row("row")
            .push(Box::new(Box1::new("a", 140.0, 10.0).with_item(a)))
            .push(Box::new(Box1::new("b", 140.0, 10.0).with_item(b)));
        let rects = layout(&mut f, 200.0, 100.0);
        assert_eq!(rects[0].w, 130.0, "a 已触底，缺口应由 b 继续承担");
        assert_eq!(rects[1].x, 130.0);
        assert_eq!(rects[1].w, 70.0);
    }

    #[test]
    fn margin_offsets_children_and_counts_in_measure() {
        let mut a = FlexItem::NO_LIMITS;
        a.margin = Edges {
            top: 5.0,
            right: 20.0,
            bottom: 7.0,
            left: 10.0,
        };
        let mut b = FlexItem::NO_LIMITS;
        b.margin = Edges::all(5.0);
        let mut f = Flex::row("row")
            .push(Box::new(Box1::new("a", 40.0, 10.0).with_item(a)))
            .push(Box::new(Box1::new("b", 40.0, 10.0).with_item(b)));

        let mut cache = LayoutCache::new();
        let natural = cache.measure(
            &mut f,
            &ScaledMetrics(1.0),
            Constraints::loose(Size::new(300.0, 300.0)),
        );
        assert_eq!(
            natural,
            Size::new(120.0, 22.0),
            "margin 应计入容器的自然尺寸"
        );

        f.arrange(
            Rect::from_size(Size::new(200.0, 100.0)),
            &ScaledMetrics(1.0),
            &mut cache,
        );
        let ra = f.children()[0].rect();
        let rb = f.children()[1].rect();
        assert_eq!(ra, Rect::new(10.0, 5.0, 40.0, 88.0));
        assert_eq!(rb, Rect::new(75.0, 5.0, 40.0, 90.0));
    }

    #[test]
    fn justify_accounts_for_margin() {
        let mut item = FlexItem::NO_LIMITS;
        item.margin = Edges {
            left: 10.0,
            right: 10.0,
            ..Edges::ZERO
        };
        let mut f = Flex::row("row")
            .justify(Justify::Center)
            .push(Box::new(Box1::new("a", 40.0, 10.0).with_item(item)));
        let rects = layout(&mut f, 200.0, 100.0);
        assert_eq!(
            rects[0].x, 80.0,
            "free = 200 - (40 + 20) = 140，居中偏移 70 再加左边距 10"
        );
        assert_eq!(rects[0].w, 40.0);
    }

    #[test]
    fn aspect_ratio_derives_cross_axis_from_final_main_size() {
        let mut item = FlexItem::NO_LIMITS;
        item.width = Dimension::Flex(1.0);
        item.aspect_ratio = Some(2.0);
        let mut f = Flex::row("row").push(Box::new(Box1::new("a", 50.0, 10.0).with_item(item)));
        let rects = layout(&mut f, 200.0, 100.0);
        assert_eq!(rects[0], Rect::new(0.0, 0.0, 200.0, 100.0));

        // 两轴都显式时，比例不得覆盖显式尺寸。
        let mut explicit = FlexItem::NO_LIMITS;
        explicit.width = Dimension::Px(100.0);
        explicit.height = Dimension::Px(40.0);
        explicit.aspect_ratio = Some(2.0);
        let mut f = Flex::row("row").push(Box::new(Box1::new("b", 50.0, 10.0).with_item(explicit)));
        let rects = layout(&mut f, 200.0, 100.0);
        assert_eq!(rects[0].size(), Size::new(100.0, 40.0));
    }

    #[test]
    fn aspect_ratio_in_column_derives_width_from_height() {
        let mut item = FlexItem::NO_LIMITS;
        item.height = Dimension::Flex(1.0);
        item.aspect_ratio = Some(0.5);
        let mut f = Flex::column("col").push(Box::new(Box1::new("a", 30.0, 20.0).with_item(item)));
        let rects = layout(&mut f, 200.0, 100.0);
        assert_eq!(rects[0], Rect::new(0.0, 0.0, 50.0, 100.0));
    }

    #[test]
    fn percent_basis_rebases_to_final_content_box() {
        let mut item = FlexItem::NO_LIMITS;
        item.basis = Dimension::Percent(50.0);
        let mut f = Flex::row("row").push(Box::new(Box1::new("a", 10.0, 10.0).with_item(item)));
        let mut cache = LayoutCache::new();
        let measured = cache.measure(
            &mut f,
            &ScaledMetrics(1.0),
            Constraints::loose(Size::new(100.0, 100.0)),
        );
        assert_eq!(measured.w, 50.0, "50% basis 在 100 宽下为 50");

        f.arrange(
            Rect::from_size(Size::new(200.0, 100.0)),
            &ScaledMetrics(1.0),
            &mut cache,
        );
        assert_eq!(
            f.children()[0].rect().w,
            100.0,
            "arrange 最终宽度变化后，百分比 basis 必须重解析"
        );
    }

    #[test]
    fn absolute_positions_relative_to_content_box() {
        let a = FlexItem::fixed(30.0, 20.0)
            .absolute(crate::AbsolutePlacement::new().left(5.0).top(5.0));
        let b = FlexItem::fixed(40.0, 10.0)
            .absolute(crate::AbsolutePlacement::new().right(10.0).bottom(5.0));
        let mut f = Flex::row("row")
            .padding(Edges::all(10.0))
            .push(Box::new(Box1::new("a", 30.0, 20.0).with_item(a)))
            .push(Box::new(Box1::new("b", 40.0, 10.0).with_item(b)));
        let rects = layout(&mut f, 200.0, 100.0);
        assert_eq!(
            rects[0],
            Rect::new(15.0, 15.0, 30.0, 20.0),
            "left/top 相对去掉 padding 的内容盒"
        );
        assert_eq!(
            rects[1],
            Rect::new(140.0, 75.0, 40.0, 10.0),
            "right/bottom 贴内容盒右/下边"
        );
    }

    #[test]
    fn absolute_stretch_detaches_from_flex_flow() {
        let mut abs_item = FlexItem::NO_LIMITS;
        abs_item.height = Dimension::Px(20.0);
        abs_item.absolute = Some(crate::AbsolutePlacement::new().stretch_x(8.0).bottom(6.0));
        let mut f = Flex::row("row")
            .align(Align::Start)
            .push(Box::new(Box1::new("a", 50.0, 20.0)))
            .push(Box::new(Box1::new("abs", 30.0, 20.0).with_item(abs_item)))
            .push(Box::new(Box1::new("b", 40.0, 20.0)));
        let rects = layout(&mut f, 200.0, 100.0);
        assert_eq!(rects[0], Rect::new(0.0, 0.0, 50.0, 20.0));
        assert_eq!(
            rects[1],
            Rect::new(8.0, 74.0, 184.0, 20.0),
            "left+right 且 width=Auto 时横向拉伸，不参与主轴推进"
        );
        assert_eq!(
            rects[2],
            Rect::new(50.0, 0.0, 40.0, 20.0),
            "后续 flow 子项紧接前一个 flow 子项"
        );
    }

    #[test]
    fn absolute_does_not_affect_natural_or_min_content_size() {
        let abs_item = FlexItem::fixed(120.0, 80.0)
            .absolute(crate::AbsolutePlacement::new().left(5.0).top(5.0));
        let mut f = Flex::row("row")
            .align(Align::Start)
            .push(Box::new(Box1::new("flow", 30.0, 10.0)))
            .push(Box::new(Box1::new("abs", 120.0, 80.0).with_item(abs_item)));
        let mut cache = LayoutCache::new();
        let metrics = ScaledMetrics(1.0);
        let measured = cache.measure(
            &mut f,
            &metrics,
            Constraints::loose(Size::new(200.0, 100.0)),
        );
        assert_eq!(measured, Size::new(30.0, 10.0));
        assert_eq!(
            f.min_content_size(&metrics, &mut cache),
            Size::new(30.0, 10.0),
            "min-content 也不得包含 absolute 子项"
        );

        f.arrange(
            Rect::from_size(Size::new(200.0, 100.0)),
            &metrics,
            &mut cache,
        );
        assert_eq!(f.children()[0].rect(), Rect::new(0.0, 0.0, 30.0, 10.0));
        assert_eq!(f.children()[1].rect(), Rect::new(5.0, 5.0, 120.0, 80.0));
    }

    #[test]
    fn absolute_in_wrap_is_not_a_line_item() {
        let abs_item = FlexItem::fixed(10.0, 10.0)
            .absolute(crate::AbsolutePlacement::new().right(0.0).bottom(0.0));
        let mut f = Flex::row("r")
            .wrap(true)
            .align(Align::Start)
            .push(Box::new(Box1::new("a", 20.0, 10.0)))
            .push(Box::new(Box1::new("b", 20.0, 10.0)))
            .push(Box::new(Box1::new("abs", 10.0, 10.0).with_item(abs_item)))
            .push(Box::new(Box1::new("c", 20.0, 10.0)));
        let rects = layout(&mut f, 50.0, 100.0);
        assert_eq!(rects[0], Rect::new(0.0, 0.0, 20.0, 10.0));
        assert_eq!(rects[1], Rect::new(20.0, 0.0, 20.0, 10.0));
        assert_eq!(rects[3], Rect::new(0.0, 10.0, 20.0, 10.0));
        assert_eq!(
            rects[2],
            Rect::new(40.0, 90.0, 10.0, 10.0),
            "wrap 内的 absolute 相对整个容器，而不是某一行带"
        );
        assert_eq!(f.wrap_lines, vec![vec![0, 1], vec![3]]);
    }

    #[test]
    fn absolute_aspect_ratio_and_margin_resolve_against_content_box() {
        let mut item = FlexItem::NO_LIMITS;
        item.width = Dimension::Px(60.0);
        item.aspect_ratio = Some(2.0);
        item.margin = Edges {
            right: 5.0,
            bottom: 5.0,
            ..Edges::ZERO
        };
        item.absolute = Some(crate::AbsolutePlacement::new().right(10.0).bottom(10.0));
        let mut f = Flex::row("row").push(Box::new(Box1::new("abs", 60.0, 10.0).with_item(item)));
        let rects = layout(&mut f, 200.0, 100.0);
        assert_eq!(rects[0], Rect::new(125.0, 55.0, 60.0, 30.0));
    }

    #[test]
    fn wrap_align_content_center_shifts_the_whole_line_block() {
        // 两行、每行高 10、容器高 100 → 剩余 80，居中起点 40。
        let mut f = Flex::row("r")
            .wrap(true)
            .align(Align::Start)
            .align_content(Align::Center)
            .push(Box::new(Box1::new("a", 20.0, 10.0)))
            .push(Box::new(Box1::new("b", 20.0, 10.0)))
            .push(Box::new(Box1::new("c", 20.0, 10.0)));
        let rects = layout(&mut f, 40.0, 100.0);
        assert_eq!(rects[0], Rect::new(0.0, 40.0, 20.0, 10.0));
        assert_eq!(rects[1], Rect::new(20.0, 40.0, 20.0, 10.0));
        assert_eq!(rects[2], Rect::new(0.0, 50.0, 20.0, 10.0));
    }

    #[test]
    fn wrap_align_content_end_anchors_to_cross_axis_end() {
        let mut f = Flex::row("r")
            .wrap(true)
            .align(Align::Start)
            .align_content(Align::End)
            .push(Box::new(Box1::new("a", 20.0, 10.0)))
            .push(Box::new(Box1::new("b", 20.0, 10.0)))
            .push(Box::new(Box1::new("c", 20.0, 10.0)));
        let rects = layout(&mut f, 40.0, 100.0);
        assert_eq!(rects[0], Rect::new(0.0, 80.0, 20.0, 10.0));
        assert_eq!(rects[2], Rect::new(0.0, 90.0, 20.0, 10.0));
    }

    #[test]
    fn wrap_align_content_stretch_grows_bands() {
        // 两行 × 10、容器 100：每行带再分 40 → 行带 50。
        let mut f = Flex::row("r")
            .wrap(true)
            .align(Align::Stretch)
            .align_content(Align::Stretch)
            .push(Box::new(Box1::new("a", 20.0, 10.0)))
            .push(Box::new(Box1::new("b", 20.0, 10.0)))
            .push(Box::new(Box1::new("c", 20.0, 10.0)));
        let rects = layout(&mut f, 40.0, 100.0);
        assert_eq!(rects[0], Rect::new(0.0, 0.0, 20.0, 50.0));
        assert_eq!(rects[2], Rect::new(0.0, 50.0, 20.0, 50.0));
        assert_eq!(f.wrap_line_heights, vec![50.0, 50.0]);
    }

    #[test]
    fn wrap_align_content_space_between_distributes_free_space_between_lines() {
        // 两行 × 10、容器 100：剩余 80 全放在两行之间 → 第二行起点 90。
        let mut f = Flex::row("r")
            .wrap(true)
            .align(Align::Start)
            .align_content_justify(Justify::SpaceBetween)
            .push(Box::new(Box1::new("a", 20.0, 10.0)))
            .push(Box::new(Box1::new("b", 20.0, 10.0)))
            .push(Box::new(Box1::new("c", 20.0, 10.0)));
        let rects = layout(&mut f, 40.0, 100.0);
        assert_eq!(rects[0], Rect::new(0.0, 0.0, 20.0, 10.0));
        assert_eq!(rects[2], Rect::new(0.0, 90.0, 20.0, 10.0));
    }

    #[test]
    fn wrap_align_content_space_around_leaves_half_a_gap_at_both_ends() {
        // 两行 × 10、容器 100：剩余 80 → 每行两侧各 20，首行起点 20。
        let mut f = Flex::row("r")
            .wrap(true)
            .align(Align::Start)
            .align_content_justify(Justify::SpaceAround)
            .push(Box::new(Box1::new("a", 20.0, 10.0)))
            .push(Box::new(Box1::new("b", 20.0, 10.0)))
            .push(Box::new(Box1::new("c", 20.0, 10.0)));
        let rects = layout(&mut f, 40.0, 100.0);
        assert_eq!(rects[0], Rect::new(0.0, 20.0, 20.0, 10.0));
        assert_eq!(rects[2], Rect::new(0.0, 70.0, 20.0, 10.0));
    }

    #[test]
    fn wrap_align_content_default_keeps_historical_start_layout() {
        let mut f = Flex::row("r")
            .wrap(true)
            .align(Align::Start)
            .push(Box::new(Box1::new("a", 20.0, 10.0)))
            .push(Box::new(Box1::new("b", 20.0, 10.0)))
            .push(Box::new(Box1::new("c", 20.0, 10.0)));
        let rects = layout(&mut f, 40.0, 100.0);
        assert_eq!(rects[0], Rect::new(0.0, 0.0, 20.0, 10.0));
        assert_eq!(rects[2], Rect::new(0.0, 10.0, 20.0, 10.0));
        assert_eq!(f.wrap_line_heights, vec![10.0, 10.0]);
    }

    #[test]
    fn grow_redistributes_after_max_width_cap() {
        let mut capped = grow_item(Axis::Horizontal, 1.0);
        capped.max_width = Dimension::Px(50.0);
        let mut f = Flex::row("row")
            .align(Align::Start)
            .push(Box::new(Box1::new("a", 20.0, 10.0).with_item(capped)))
            .push(Box::new(
                Box1::new("b", 20.0, 10.0).with_item(grow_item(Axis::Horizontal, 1.0)),
            ));

        let rects = layout(&mut f, 300.0, 100.0);
        assert_eq!(rects[0], Rect::new(0.0, 0.0, 50.0, 10.0));
        assert_eq!(
            rects[1],
            Rect::new(50.0, 0.0, 250.0, 10.0),
            "a 触顶后剩余空间应继续分给 b"
        );
    }

    #[test]
    fn grow_redistributes_after_min_width_floor() {
        let mut floored = grow_item(Axis::Horizontal, 1.0);
        floored.min_width = Dimension::Px(200.0);
        let mut f = Flex::row("row")
            .align(Align::Start)
            .push(Box::new(Box1::new("a", 20.0, 10.0).with_item(floored)))
            .push(Box::new(
                Box1::new("b", 20.0, 10.0).with_item(grow_item(Axis::Horizontal, 1.0)),
            ));

        let rects = layout(&mut f, 300.0, 100.0);
        assert_eq!(rects[0], Rect::new(0.0, 0.0, 200.0, 10.0));
        assert_eq!(
            rects[1],
            Rect::new(200.0, 0.0, 100.0, 10.0),
            "a 触底后剩余空间应重新分配而不是各占 150"
        );
    }

    #[test]
    fn grow_capped_items_leave_free_space_for_justify() {
        let mut a = grow_item(Axis::Horizontal, 1.0);
        a.max_width = Dimension::Px(50.0);
        let mut b = grow_item(Axis::Horizontal, 1.0);
        b.max_width = Dimension::Px(100.0);
        let mut f = Flex::row("row")
            .align(Align::Start)
            .justify(Justify::End)
            .push(Box::new(Box1::new("a", 20.0, 10.0).with_item(a)))
            .push(Box::new(Box1::new("b", 20.0, 10.0).with_item(b)));

        let rects = layout(&mut f, 300.0, 100.0);
        assert_eq!(rects[0], Rect::new(150.0, 0.0, 50.0, 10.0));
        assert_eq!(
            rects[1],
            Rect::new(200.0, 0.0, 100.0, 10.0),
            "被 max 截断后的 150px 空闲空间必须参与 justify"
        );
    }

    #[test]
    fn column_grow_redistributes_after_max_height_cap() {
        let mut capped = grow_item(Axis::Vertical, 1.0);
        capped.max_height = Dimension::Px(50.0);
        let mut f = Flex::column("col")
            .push(Box::new(Box1::new("a", 20.0, 20.0).with_item(capped)))
            .push(Box::new(
                Box1::new("b", 20.0, 20.0).with_item(grow_item(Axis::Vertical, 1.0)),
            ));

        let rects = layout(&mut f, 100.0, 300.0);
        assert_eq!(rects[0], Rect::new(0.0, 0.0, 100.0, 50.0));
        assert_eq!(
            rects[1],
            Rect::new(0.0, 50.0, 100.0, 250.0),
            "纵向 grow 应与横向对称地重新分配"
        );
    }

    #[test]
    fn column_grow_redistributes_after_min_height_floor() {
        let mut floored = grow_item(Axis::Vertical, 1.0);
        floored.min_height = Dimension::Px(200.0);
        let mut f = Flex::column("col")
            .push(Box::new(Box1::new("a", 20.0, 20.0).with_item(floored)))
            .push(Box::new(
                Box1::new("b", 20.0, 20.0).with_item(grow_item(Axis::Vertical, 1.0)),
            ));

        let rects = layout(&mut f, 100.0, 300.0);
        assert_eq!(rects[0], Rect::new(0.0, 0.0, 100.0, 200.0));
        assert_eq!(rects[1], Rect::new(0.0, 200.0, 100.0, 100.0));
    }

    #[test]
    fn wrap_line_grow_redistributes_with_max_cap() {
        let mut capped = grow_item(Axis::Horizontal, 1.0);
        capped.max_width = Dimension::Px(50.0);
        let mut f = Flex::row("row")
            .wrap(true)
            .align(Align::Start)
            .push(Box::new(Box1::new("a", 40.0, 10.0).with_item(capped)))
            .push(Box::new(
                Box1::new("b", 20.0, 10.0).with_item(grow_item(Axis::Horizontal, 1.0)),
            ))
            .push(Box::new(Box1::new("c", 60.0, 10.0)));

        let rects = layout(&mut f, 100.0, 100.0);
        assert_eq!(f.wrap_lines, vec![vec![0, 1], vec![2]]);
        assert_eq!(rects[0], Rect::new(0.0, 0.0, 50.0, 10.0));
        assert_eq!(rects[1], Rect::new(50.0, 0.0, 50.0, 10.0));
        assert_eq!(rects[2], Rect::new(0.0, 10.0, 60.0, 10.0));
    }

    #[test]
    fn dpi_scaled_grow_bounds_use_physical_pixels() {
        let mut capped = grow_item(Axis::Horizontal, 1.0);
        capped.max_width = Dimension::Px(50.0);
        let mut max_row = Flex::row("max")
            .align(Align::Start)
            .push(Box::new(Box1::new("a", 20.0, 10.0).with_item(capped)))
            .push(Box::new(
                Box1::new("b", 20.0, 10.0).with_item(grow_item(Axis::Horizontal, 1.0)),
            ));
        let max_rects = layout_scaled(&mut max_row, 400.0, 200.0, 2.0);
        assert_eq!(max_rects[0], Rect::new(0.0, 0.0, 100.0, 10.0));
        assert_eq!(
            max_rects[1],
            Rect::new(100.0, 0.0, 300.0, 10.0),
            "50 DIP max_width 在 2x 下是 100 物理像素"
        );

        let mut floored = grow_item(Axis::Horizontal, 1.0);
        floored.min_width = Dimension::Px(150.0);
        let mut min_row = Flex::row("min")
            .align(Align::Start)
            .push(Box::new(Box1::new("a", 20.0, 10.0).with_item(floored)))
            .push(Box::new(
                Box1::new("b", 20.0, 10.0).with_item(grow_item(Axis::Horizontal, 1.0)),
            ));
        let min_rects = layout_scaled(&mut min_row, 400.0, 200.0, 2.0);
        assert_eq!(min_rects[0], Rect::new(0.0, 0.0, 300.0, 10.0));
        assert_eq!(
            min_rects[1],
            Rect::new(300.0, 0.0, 100.0, 10.0),
            "150 DIP min_width 在 2x 下是 300 物理像素"
        );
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

    /// wrap 行内的 flex 子项应吃满**本行**剩余空间，同时不得越出行宽。
    #[test]
    fn wrap_line_grows_flex_child_without_overflow() {
        let mut grow = Box1::new("g", 20.0, 10.0);
        grow.item.width = crate::Dimension::Flex(1.0);
        let mut f = Flex::row("r")
            .wrap(true)
            .push(Box::new(Box1::new("a", 40.0, 10.0)))
            .push(Box::new(grow))
            .push(Box::new(Box1::new("c", 30.0, 10.0)));
        let (_size, rects) = layout(&mut f, 100.0, 100.0);
        assert_eq!(rects[0].w, 40.0);
        assert_eq!(rects[1].x, 40.0);
        assert_eq!(rects[1].w, 30.0, "grow 子项应吃满本行剩余空间");
        assert_eq!(rects[2].x, 70.0);
        assert_eq!(rects[2].right(), 100.0);
    }

    /// margin 必须计入分行宽度：两项各 60 外宽时，100 宽容器应分成两行。
    #[test]
    fn wrap_counts_margin_in_line_breaks() {
        let mut a = Box1::new("a", 40.0, 10.0);
        a.item.margin = Edges {
            left: 10.0,
            right: 10.0,
            ..Edges::ZERO
        };
        let mut b = Box1::new("b", 40.0, 10.0);
        b.item.margin = Edges {
            left: 10.0,
            right: 10.0,
            ..Edges::ZERO
        };
        let mut f = Flex::row("r")
            .wrap(true)
            .push(Box::new(a))
            .push(Box::new(b));
        let (_size, rects) = layout(&mut f, 100.0, 100.0);
        assert!(rects[1].y > rects[0].y, "margin 外宽 120 > 100 应换行");
        assert_eq!(rects[0].x, 10.0);
        assert_eq!(rects[1].x, 10.0);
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

    #[test]
    fn t8_size_for_arrange_checks_constraints() {
        let measured = Rc::new(Cell::new(0));
        let mut probe = MetricProbe::new("arrange-constraints", measured.clone());
        let mut cache = LayoutCache::new();
        let metrics = MetricMetrics::new(1.0, 0);

        let measured_size = cache.measure(&mut probe, &metrics, loose());
        assert_eq!(measured_size, Size::new(100.0, 10.0));
        assert_eq!(measured.get(), 1);

        let arranged_size = cache.size_for_arrange(
            &mut probe,
            &metrics,
            Constraints::loose(Size::new(40.0, 300.0)),
        );
        assert_eq!(
            arranged_size,
            Size::new(40.0, 10.0),
            "约束变化后不得复用旧约束下测得的尺寸"
        );
        assert_eq!(measured.get(), 2, "约束不匹配必须重新 measure");
    }

    #[test]
    fn t9_flex_arrange_fallback_rechecks_child_constraints() {
        let measured = Rc::new(Cell::new(0));
        let mut flex = Flex::row("fallback-container")
            .push(Box::new(MetricProbe::new("kept-child", measured.clone())));
        let mut cache = LayoutCache::new();
        let metrics = MetricMetrics::new(1.0, 0);

        let measured_size = cache.measure(
            &mut flex,
            &metrics,
            Constraints::tight(Size::new(100.0, 100.0)),
        );
        assert_eq!(measured_size, Size::new(100.0, 100.0));
        assert_eq!(measured.get(), 1);

        // 子项数量在 measure 与 arrange 之间改变，触发 Flex 的
        // `measured.len() != children.len()` fallback 路径。实际可用宽度
        // 也从 100 缩到 40，旧子项必须按新约束重新测量。
        flex.push_boxed(Box::new(MetricProbe::new("added-child", measured.clone())));
        flex.arrange(Rect::new(0.0, 0.0, 40.0, 100.0), &metrics, &mut cache);

        assert_eq!(
            flex.children()[0].rect().size().w,
            40.0,
            "fallback 不得把旧约束下的 100px 宽用于 40px 容器"
        );
        assert_eq!(measured.get(), 3, "两个子项都必须在当前约束下测量一次");
    }

    struct ThemeMetricMetrics {
        tokens: Cell<ThemeTokens>,
    }

    impl ThemeMetricMetrics {
        fn new() -> Self {
            Self {
                tokens: Cell::new(ThemeTokens::DEFAULT),
            }
        }

        fn set_tokens(&self, tokens: ThemeTokens) {
            self.tokens.set(tokens);
        }
    }

    impl TextMetrics for ThemeMetricMetrics {
        fn measure_text(&self, _text: &str, _style: &TextStyle) -> Size {
            Size::new(8.0, 16.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }

        fn theme_tokens(&self) -> ThemeTokens {
            self.tokens.get()
        }
    }

    struct ThemeMetricProbe {
        id: &'static str,
        measured: Rc<Cell<u32>>,
        rect: Rect,
    }

    impl ThemeMetricProbe {
        fn new(id: &'static str, measured: Rc<Cell<u32>>) -> Self {
            Self {
                id,
                measured,
                rect: Rect::ZERO,
            }
        }
    }

    impl Widget for ThemeMetricProbe {
        fn id(&self) -> &str {
            self.id
        }

        fn measure(
            &mut self,
            metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            self.measured.set(self.measured.get() + 1);
            let tokens = metrics.theme_tokens();
            constraints.constrain(Size::new(tokens.spacing.md, tokens.control.height))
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

    #[test]
    fn t10_theme_token_change_remeasures_and_color_only_change_hits() {
        let measured = Rc::new(Cell::new(0));
        let mut root = MetricContainer::new(
            "theme-root",
            vec![Box::new(ThemeMetricProbe::new(
                "theme-child",
                measured.clone(),
            ))],
        );
        let metrics = ThemeMetricMetrics::new();
        let mut cache = LayoutCache::new();
        let viewport = Size::new(400.0, 300.0);

        let first = layout_tree(&mut root, viewport, &metrics, &mut cache);
        assert!(!first.skipped);
        assert_eq!(
            root.children()[0].rect().size(),
            Size::new(
                ThemeTokens::DEFAULT.spacing.md,
                ThemeTokens::DEFAULT.control.height
            )
        );
        assert_eq!(measured.get(), 1);

        let mut tokens = ThemeTokens::DEFAULT;
        tokens.spacing.md = 30.0;
        tokens.control.height = 48.0;
        metrics.set_tokens(tokens);
        let second = layout_tree(&mut root, viewport, &metrics, &mut cache);
        assert!(!second.skipped, "主题令牌变化后根 fast path 不得跳过");
        assert_eq!(second.measured, 2, "根与子节点都必须按新令牌重测");
        assert_eq!(
            root.children()[0].rect().size(),
            Size::new(30.0, 48.0),
            "控件的 token 派生尺寸必须随主题更新"
        );
        assert_eq!(measured.get(), 2);

        tokens.focus_ring.color = Color::rgba(1.0, 0.0, 0.0, 1.0);
        metrics.set_tokens(tokens);
        let color_only = layout_tree(&mut root, viewport, &metrics, &mut cache);
        assert!(
            color_only.skipped,
            "仅焦点环颜色变化不影响几何，应继续命中布局缓存"
        );
        assert_eq!(measured.get(), 2);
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
    fn flex_child_mutations_bump_layout_version_and_invalidate_tree_cache() {
        let measured = Rc::new(Cell::new(0));
        let mut flex =
            Flex::row("mutable-flex").push(Box::new(CountingLeaf::new("first", measured.clone())));
        let metrics = FixedMetrics;
        let mut cache = LayoutCache::new();
        let tree_viewport = Size::new(100.0, 100.0);

        let first = layout_tree(&mut flex, tree_viewport, &metrics, &mut cache);
        assert!(!first.skipped);
        assert_eq!(flex.children().len(), 1);
        let v1 = flex.layout_version();
        assert!(v1 > 0, "push 构造后即应具有稳定版本");

        flex.push_boxed(Box::new(CountingLeaf::new("second", measured.clone())));
        let v2 = flex.layout_version();
        assert!(v2 > v1, "push_boxed 必须 bump layout_version");
        let second = layout_tree(&mut flex, tree_viewport, &metrics, &mut cache);
        assert!(!second.skipped, "新子项必须使根缓存失效");
        assert_eq!(flex.children().len(), 2);
        assert!(
            flex.children()[1].rect().w > 0.0,
            "新追加子项必须被实际 arrange，而不能沿用旧缓存"
        );
        assert!(measured.get() >= 2);

        let before_traversal = flex.layout_version();
        assert!(flex.children_mut_for_traversal().is_some());
        assert_eq!(
            flex.layout_version(),
            before_traversal,
            "只读遍历不得 bump layout_version"
        );

        flex.children_mut().expect("flex children").pop();
        let v3 = flex.layout_version();
        assert!(
            v3 > before_traversal,
            "children_mut 必须 bump layout_version"
        );
        let third = layout_tree(&mut flex, tree_viewport, &metrics, &mut cache);
        assert!(!third.skipped, "移除子项后必须重新布局");
        assert_eq!(flex.children().len(), 1);
        assert_eq!(flex.layout_version(), v3, "布局本身不得继续 bump Flex 版本");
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
