//! 语义树：把 Widget 树变成"可查询、可注入、可命中"的结构。
//!
//! 这层是自动化友好的核心：外部只能通过 id 操作节点，
//! 拿到的矩形与语义与实际渲染完全一致（同一棵树算出来的）。

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use crate::fasthash::{fast_map, FastMap};
use web_time::{Duration, Instant};

use crate::event::{
    DispatchOutcome, EventPhase, FocusSource, MouseButton, PointerCapture, PointerId, PointerKind,
};
use crate::event::{EventResult, UiEvent};
use crate::geometry::{Affine2D, Pos, Rect, Size};
use crate::text_store::{TextStoreCapabilities, TextStoreSnapshot};
use crate::widget::{
    ActionSpec, Axis, EventCtx, InputKind, LayerSpec, LiveRegion, PopupKind, RenderCtx, Role,
    Semantics, TextMetrics, Visibility, Widget, DEFAULT_DOUBLE_CLICK_WINDOW,
};

/// 对外暴露的节点快照。RPC 的 `get_tree` 直接序列化它。
#[derive(Clone, Debug)]
pub struct NodeInfo {
    /// 节点 id（树内唯一）。
    pub id: String,
    /// 角色名；主题查表与语义过滤都用它。
    pub role: Role,
    /// 布局后的屏幕矩形。
    pub rect: Rect,
    /// 是否持有键盘焦点。
    pub focused: bool,
    /// 语义信息（标签、值、动作）；这就是外部工具看到的内容。
    pub semantics: Semantics,
    /// **活动后代**的 id（ARIA `aria-activedescendant` 等价物）。
    ///
    /// 语义：这个节点里"当前被操作的是哪一个后代" —— 焦点留在容器上（键盘还没移动），
    /// 但**读屏器应当跟着念哪一个**。典型用例是虚拟化表格：容器持焦点，
    /// `←/→/↑/↓` 移动的是"当前单元格"，读屏器要跟着念那个单元格。
    ///
    /// 约定：**必须指向同一棵快照里真实存在的节点**（悬空的 id 会让平台层崩）。
    pub active_descendant: Option<String>,
    /// 子节点。
    pub children: Vec<NodeInfo>,
}

/// 应用级 live announcement 的优先级。
///
/// 与 [`LiveRegion`] 的关系：`LiveRegion` 描述任一语义节点自身的播报方式，
/// 本枚举只用于 [`UiTree::announce`] 的应用级公告队列。它刻意不包含 `Off`：
/// "发一条不播报的公告"没有意义，调用方应直接不调用。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AnnouncementPriority {
    /// 礼貌播报：等当前朗读结束后再说（状态栏、保存成功等）。
    Polite,
    /// 立即播报：打断当前朗读（错误、危险操作等）。
    Assertive,
}

impl AnnouncementPriority {
    /// 对应的语义 live 级别。
    pub const fn live_region(self) -> LiveRegion {
        match self {
            AnnouncementPriority::Polite => LiveRegion::Polite,
            AnnouncementPriority::Assertive => LiveRegion::Assertive,
        }
    }

    /// 对应的 ARIA/AccessKit 角色。
    pub const fn role(self) -> Role {
        match self {
            AnnouncementPriority::Polite => Role::STATUS,
            AnnouncementPriority::Assertive => Role::ALERT,
        }
    }

    /// 稳定字符串标识（诊断与平台适配）。
    pub const fn as_str(self) -> &'static str {
        match self {
            AnnouncementPriority::Polite => "polite",
            AnnouncementPriority::Assertive => "assertive",
        }
    }
}

/// 一条应用级 live announcement。
///
/// `sequence` 由 [`UiTree::announce`] 单调分配；平台适配层可据此判断是否
/// 已经消费过该公告，而不必比较文本（相同文本可能是有意的再次播报）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Announcement {
    /// 单调递增序号（从 1 开始）。
    pub sequence: u64,
    /// 实际播报文本（首尾空白已去除，保证非空）。
    pub text: String,
    /// 播报优先级。
    pub priority: AnnouncementPriority,
}

impl NodeInfo {
    /// 深度优先找节点。
    pub fn find(&self, id: &str) -> Option<&NodeInfo> {
        if self.id == id {
            return Some(self);
        }
        self.children.iter().find_map(|c| c.find(id))
    }

    /// 扁平化遍历。
    pub fn walk(&self, f: &mut impl FnMut(&NodeInfo)) {
        f(self);
        for c in &self.children {
            c.walk(f);
        }
    }
}

/// 单次调试查询最多返回的节点数。
///
/// 查询在 UI 线程的帧边界执行；无上限的 `usize::MAX` 会让一个调试请求
/// 遍历整棵大树并分配同样多的引用，直接拖住渲染。4096 足够调试工具分页使用，
/// 同时把单帧工作量限制在可预期范围内。
pub const DEBUG_QUERY_MAX_LIMIT: usize = 4096;

/// 单次调试查询最多访问的节点数（含未命中节点）。
///
/// `DEBUG_QUERY_MAX_LIMIT` 只限制**返回数量**：一个“匹配很少但树很大”的
/// 选择器仍可能遍历整棵树。该预算把帧边界上的遍历成本也封顶；达到预算后
/// 查询返回已遍历前缀的命中结果，不报错。
pub const DEBUG_QUERY_MAX_VISITED: usize = 16_384;

/// 公告历史最多保留的条数。公告是"最近发生了什么"的窗口，不是审计日志；
/// 无界增长只会让长期运行的应用慢慢泄漏内存。
const MAX_ANNOUNCEMENTS: usize = 32;

/// 语义快照里 polite live 虚拟节点的稳定 id。
pub const ANNOUNCEMENT_POLITE_ID: &str = "__y901_live_polite";
/// 语义快照里 assertive live 虚拟节点的稳定 id。
pub const ANNOUNCEMENT_ASSERTIVE_ID: &str = "__y901_live_assertive";

/// 调试查询命中的节点来源。
///
/// `popups` 的 `z_index` 是**打开浮层**在开启顺序中的序号：`0` 是最底层，
/// 数值越大越靠上。它不是平台原生表面索引，也不会为关闭但仍保留到下一次
/// 输入 sweep 的浮层占位。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DebugNodeOrigin {
    /// 主控件树。
    Main,
    /// 打开的浮层树。
    Popup {
        /// 浮层根控件 id。
        id: String,
        /// 打开浮层中的 z-order，`0` 为最底层。
        z_index: u32,
    },
}

/// 调试查询返回的最小节点引用。
///
/// 刻意**不包含** `label` / `value` / `description` / `state` / `props`。
/// 这些字段可能包含业务载荷；需要完整视图时使用 `UiTree::snapshot_json()`，
/// 该入口复用既有敏感字段脱敏规则。
#[derive(Clone, Debug, PartialEq)]
pub struct DebugNodeRef {
    /// 节点 id。
    pub id: String,
    /// 节点角色名。
    pub role: String,
    /// 布局后的矩形。
    pub rect: Rect,
    /// 是否持有键盘焦点。
    pub focused: bool,
    /// 是否敏感。无载荷字段，因此不会旁路暴露值。
    pub sensitive: bool,
    /// 节点来自主树还是某个打开浮层。
    pub origin: DebugNodeOrigin,
}

impl DebugNodeRef {
    /// 序列化为稳定、仅含引用信息的 JSON。
    pub fn to_json(&self) -> crate::json::Json {
        let origin = match &self.origin {
            DebugNodeOrigin::Main => crate::json::Json::obj().set("kind", "main"),
            DebugNodeOrigin::Popup { id, z_index } => crate::json::Json::obj()
                .set("kind", "popup")
                .set("id", id.clone())
                .set("z", *z_index),
        };
        crate::json::Json::obj()
            .set("id", self.id.clone())
            .set("role", self.role.clone())
            .set(
                "rect",
                crate::json::Json::obj()
                    .set("x", self.rect.x)
                    .set("y", self.rect.y)
                    .set("w", self.rect.w)
                    .set("h", self.rect.h),
            )
            .set("focused", self.focused)
            .set("sensitive", self.sensitive)
            .set("origin", origin)
    }
}

/// Inspector 单次导出的最大节点数。
///
/// Inspector 在 UI 线程按需生成；限制上限可以避免一条调试快捷键在超大树上
/// 造成无法预期的帧停顿。超过上限时只返回前序遍历的前缀。
pub const DEBUG_INSPECT_MAX_NODES: usize = 4096;

/// Inspector 使用的扁平节点信息。
///
/// 与 [`DebugNodeRef`] 的区别：
/// - 保留 `parent`，调用方可以重建父链；
/// - 补充 `focusable`、`open`、`clip` 与 `visible_rect`，用于解释“为什么点不到”；
/// - `label` 只用于开发面板显示，敏感节点固定为 `<redacted>`，不导出 value /
///   description / state / props。
#[derive(Clone, Debug, PartialEq)]
pub struct DebugInspectNode {
    /// 节点 id。
    pub id: String,
    /// 节点角色名。
    pub role: String,
    /// 脱敏后的标签；敏感节点固定为 `<redacted>`。
    pub label: String,
    /// 布局矩形。
    pub rect: Rect,
    /// 与祖先/自身 clip 和视口相交后的可见矩形。
    pub visible_rect: Rect,
    /// 节点自身声明的裁剪矩形。
    pub clip: Option<Rect>,
    /// 相对主树或浮层根节点的深度。
    pub depth: u16,
    /// 父节点 id；主树根和浮层根为 `None`。
    pub parent: Option<String>,
    /// 是否持有键盘焦点。
    pub focused: bool,
    /// 是否可接受键盘焦点。
    pub focusable: bool,
    /// 当前是否处于打开状态。
    pub open: bool,
    /// 是否标记为敏感。
    pub sensitive: bool,
    /// 节点来自主树还是某个打开浮层。
    pub origin: DebugNodeOrigin,
}

/// 下一个可表示的 `f32`（朝 +∞ 走一格）。
///
/// 只用于 [`DirtyRegion::bounds`] 的"宁可多覆盖一个 ULP"：`Rect` 用 `x + w` 重算
/// 右边界，f32 下 `x + (x1 - x) != x1` 是常态。
fn next_up(v: f32) -> f32 {
    if !v.is_finite() || v == f32::MAX {
        return v;
    }
    if v == 0.0 {
        return f32::from_bits(1); // 最小的正次正规数
    }
    let bits = v.to_bits();
    f32::from_bits(if v > 0.0 { bits + 1 } else { bits - 1 })
}

/// 脏区：本帧需要重绘的区域集合。
///
/// 空集合 = 无事发生；`full` = 整窗重绘（首帧、主题变更、设备重建）。
#[derive(Clone, Debug, Default)]
pub struct DirtyRegion {
    full: bool,
    rects: Vec<Rect>,
}

impl DirtyRegion {
    /// 整窗脏区（等价于"全部重画"）。
    ///
    /// 注意：它不代表"一个覆盖全窗的矩形"，而是一个 `full` 标志——后续 `add()`
    /// 会被忽略（已经是全量）。
    pub fn full() -> Self {
        Self {
            full: true,
            rects: Vec::new(),
        }
    }

    /// 把一个矩形并入脏区。
    ///
    /// 已在 `full` 状态或矩形为空时直接返回（无副作用）。
    /// 脏区列表的上限。需要新增一个无法与现有块合并的矩形且已满时，退化为整窗重绘。
    ///
    /// 为什么在 `add` 里就退化（而不是等到渲染时）：
    /// `add` 是 O(n) 线性扫描，碎片时总体是 O(n²)。
    /// 实测：10k 次追加要 145ms。上限一到就整窗，把最坏情况压回 O(1)。
    pub const MAX_RECTS: usize = 16;

    /// 两块是否**真实重叠**（重叠面积 > 0）。
    ///
    /// 为何不用“边贴边即可合并”：零重叠时 `area(A∪B) − area(A) − area(B)` 恒 ≥ 0，
    /// 而合并只能省一次切换 —— 几何上相邻并不代表合并后面积不增。
    /// 实测反例：1000×1 与 1×1000 在角上相贴 → 合并成 1000×1001（过度覆盖 500×）。
    fn overlaps(a: Rect, b: Rect) -> bool {
        let x = a.x < b.x + b.w && b.x < a.x + a.w;
        let y = a.y < b.y + b.h && b.y < a.y + a.h;
        x && y
    }

    /// 追加一块脏区。为什么不合并成包围盒：两块不相邻的脏区合并后，中间的空白也会被清屏——而 CPU 侧已跳过那些节点，结果就是一块黑。
    pub fn add(&mut self, rect: Rect) {
        if self.full || rect.is_empty() {
            return;
        }
        // 合并策略（两向 + 相交取并）：
        // 1. 新矩形被已有矩形包含  → 什么也不用做；
        // 2. 新矩形包含了已有矩形  → 删掉已有（否则流式增长会无限堆积）；
        // 3. 两者相交                  → 用并集替换（少一个矩形，且不漏画）。
        // 之前只有 (1)，流式输出这种"逐次变大"的脏区会一直追加，
        // 然后撞上 MAX_DIRTY_RECTS 降级成整窗重绘。
        let mut i = 0;
        while i < self.rects.len() {
            let r = self.rects[i];
            if r.contains_rect(rect) {
                return;
            }
            if rect.contains_rect(r) {
                self.rects.swap_remove(i);
                continue;
            }
            if Self::overlaps(r, rect) {
                let merged = r.union(rect);
                self.rects.swap_remove(i);
                // 合并后的矩形可能还能合并其它的：递归一次（数量小，不担心栈深）
                self.add(merged);
                return;
            }
            i += 1;
        }
        // 地板保护：只有合并后仍需新增独立矩形且已经达到上限，才退化为整窗。
        if self.rects.len() >= Self::MAX_RECTS {
            self.full = true;
            self.rects.clear();
            return;
        }
        self.rects.push(rect);
    }

    /// 是否整窗重绘（此时 `rects()` 无意义）。
    pub fn is_full(&self) -> bool {
        self.full
    }

    /// 是否没有脏区（可以整帧跳过绘制）。
    pub fn is_empty(&self) -> bool {
        !self.full && self.rects.is_empty()
    }

    /// 脏区块数。
    pub fn len(&self) -> usize {
        self.rects.len()
    }

    /// 矩形是否与脏区相交。
    pub fn intersects(&self, rect: Rect) -> bool {
        if self.full {
            return true;
        }
        self.rects.iter().any(|r| !r.intersect(rect).is_empty())
    }

    /// 清空脏区（渲染完成后调用）。
    pub fn clear(&mut self) {
        self.full = false;
        self.rects.clear();
    }

    /// 脏矩形列表（`is_full()` 为真时无意义——那时整窗都要重绘）。
    ///
    /// 返回：只读切片，供渲染后端做 scissor / 局部绘制。
    /// 副作用：无。
    pub fn rects(&self) -> &[Rect] {
        &self.rects
    }

    /// 把所有脏矩形合并成一个包围盒（忽略空集）。
    ///
    /// 返回：`None` = 没有脏矩形（且不是 full）；否则是覆盖全部脏块的矩形。
    /// 用途：后端设置单一 scissor 时用它，避免逐矩形多次 draw。
    ///
    /// ## 为什么最后要"向外扩一个 ULP"
    ///
    /// `Rect` 存的是 `(x, y, w, h)`，右边界由 `x + w` **重新算出来**。而
    /// `w = x1 - x0` 之后再算 `x0 + w`，在 f32 下**不保证**等于 `x1`：
    ///
    /// ```text
    /// x0 = 54.8, x1 = 424.72 → w = 369.91998 → x0 + w = 424.71997 < 424.72
    /// ```
    ///
    /// 于是"覆盖全部脏块"这个契约会被违反 3e-5 —— 属性测试 2026-11-27 抓到
    /// 脏块右边缘恰好等于包围盒右边缘时 `bounds().contains_rect(块)` 为 `false`。
    /// 用在 scissor 上就是**最右一列像素不重绘**（残影），用来做断言就是随机红。
    /// 契约是"覆盖"，所以宁可宽一个 ULP 也不能窄一个。
    pub fn bounds(&self) -> Option<Rect> {
        let mut it = self.rects.iter().filter(|r| !r.is_empty());
        let first = *it.next()?;
        let (x0, y0, x1, y1) = it.fold(
            (first.x, first.y, first.right(), first.bottom()),
            |(x0, y0, x1, y1), r| {
                (
                    x0.min(r.x),
                    y0.min(r.y),
                    x1.max(r.right()),
                    y1.max(r.bottom()),
                )
            },
        );
        let mut w = x1 - x0;
        let mut h = y1 - y0;
        if x0 + w < x1 {
            w = next_up(w);
        }
        if y0 + h < y1 {
            h = next_up(h);
        }
        Some(Rect::new(x0, y0, w, h))
    }
}

#[cfg(test)]
mod dirty_bounds_tests {
    use super::*;

    /// **`bounds()` 必须严格罩住每个脏块**（含右/下边缘恰好相切的情况）。
    ///
    /// 回归：`Rect` 用 `x + w` 重算边界，而 `w = x1 - x0` 之后再相加在 f32 下
    /// 常常回不到 `x1`（差 1 个 ULP）。曾导致 `bounds().contains_rect(块) == false`：
    /// 拿它当 scissor 会漏掉最右一列像素，拿它做断言会随机红。
    #[test]
    fn bounds_covers_every_rect_even_when_edges_touch_exactly() {
        let mut d = DirtyRegion::default();
        // 两个矩形的右边界都落在 424.72 上：正是 f32 会掉精度的那种值。
        d.add(Rect::new(54.8, 93.4, 369.92, 246.36));
        d.add(Rect::new(370.0, 93.4, 54.72, 3.84));
        let b = d.bounds().expect("有脏块就该有包围盒");
        for r in d.rects() {
            assert!(
                b.contains_rect(*r),
                "bounds {b:?} 没罩住脏块 {r:?}（右/下边缘被 f32 舍入吃掉了一个 ULP）"
            );
        }
    }

    #[test]
    fn max_rects_allows_contained_and_overlapping_additions_before_degrading() {
        let mut d = DirtyRegion::default();
        for index in 0..DirtyRegion::MAX_RECTS {
            d.add(Rect::new(index as f32 * 10.0, 0.0, 1.0, 1.0));
        }
        assert_eq!(d.len(), DirtyRegion::MAX_RECTS);

        // 包含在已有块内的第 17 个矩形不应触发整窗。
        d.add(Rect::new(0.25, 0.25, 0.25, 0.25));
        assert!(!d.is_full());
        assert_eq!(d.len(), DirtyRegion::MAX_RECTS);

        // 与已有块相交的矩形应先合并；即使数量不增，也不应因已满而退化。
        d.add(Rect::new(0.5, 0.0, 1.0, 1.0));
        assert!(!d.is_full());
        assert_eq!(d.len(), DirtyRegion::MAX_RECTS);

        // 第 17 个真正独立的矩形才退化为 full。
        d.add(Rect::new(
            DirtyRegion::MAX_RECTS as f32 * 10.0,
            0.0,
            1.0,
            1.0,
        ));
        assert!(d.is_full());
        assert!(d.rects().is_empty());
    }
}

/// 在**任意子树**里取包含该点的最深节点（后序优先：后画的在上）。
///
/// 与 `hit_index` 的区别：这里只做"子树内最深"，不依赖 `paint_order`，
/// 因为浮层不在普通节点索引里。坐标是**绝对屏幕坐标**（浮层的 `arrange`
/// 用的就是 `place_popup` 返回的屏幕矩形）。
fn deepest_at(node: &dyn Widget, pos: Pos) -> Option<&dyn Widget> {
    deepest_at_in(node, pos, None)
}

fn combine_clip(outer: Option<Rect>, inner: Option<Rect>) -> Option<Rect> {
    match (outer, inner) {
        (Some(a), Some(b)) => Some(a.intersect(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn node_effective_clip(node: &dyn Widget, inherited_clip: Option<Rect>) -> Option<Rect> {
    combine_clip(inherited_clip, node.clip())
}

fn child_inherited_clip(
    node: &dyn Widget,
    node_rect: Rect,
    effective_clip: Option<Rect>,
    child_rect: Rect,
) -> Option<Rect> {
    let extra = node
        .children_clip(child_rect)
        .map(|clip| clip.intersect(node_rect));
    combine_clip(effective_clip, extra)
}

fn deepest_at_in(node: &dyn Widget, pos: Pos, inherited_clip: Option<Rect>) -> Option<&dyn Widget> {
    if !node_is_visible(node) {
        return None;
    }
    let rect = node.rect();
    let effective_clip = node_effective_clip(node, inherited_clip);
    let visible = effective_clip.map_or(rect, |clip| rect.intersect(clip));
    if !visible.contains(pos) {
        return None;
    }
    // 后访问者（树序靠后 = 后画）优先。
    for child in node.children().iter().rev() {
        let child_clip = child_inherited_clip(node, rect, effective_clip, child.rect());
        if let Some(hit) = deepest_at_in(child.as_ref(), pos, child_clip) {
            return Some(hit);
        }
    }
    Some(node)
}

/// 浮层宿主策略：窗口内 Overlay 或平台原生弹层表面。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PopupHosting {
    /// 沿用现有窗口内 Overlay；所有绘制与命中都发生在主窗口。
    #[default]
    InWindow,
    /// 浮层超出主窗口客户区时，交给平台创建原生弹层表面。
    NativeWhenClipped,
}

/// 一个应当由平台原生表面托管的浮层。
///
/// 矩形是**主窗口客户区坐标**（与 `Popup::rect` 一致），平台负责把它
/// 换算成屏幕坐标。当前每个窗口最多显示一个原生弹层。
#[derive(Clone, Debug, PartialEq)]
pub struct NativePopupSurface {
    /// 浮层 id（即内部控件 id）。
    pub id: String,
    /// 浮层在主窗口坐标系里的完整矩形，可以超出主窗口客户区。
    pub rect: Rect,
}

/// 键盘与 IME 的唯一所有者。
///
/// 一个窗口同一时刻只允许主窗口或一个浮层持有键盘/IME 所有权；平台层不得
/// 根据自己观察到的窗口焦点反推这个值。
///
/// 该值反映**实际焦点控件**所属的 owner，不保证等于栈顶浮层：例如上层
/// Tooltip 没有可聚焦内容时，焦点仍可能留在下层 popup 或主窗口。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PopupFocusOwner {
    /// 主窗口拥有键盘与 IME。
    Main,
    /// 指定 id 的浮层拥有键盘与 IME。
    Popup(String),
}

/// 指针捕获的唯一所有者。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PopupPointerOwner {
    /// 主窗口拥有指针捕获，或当前没有捕获。
    Main,
    /// 指定 id 的浮层拥有指针捕获。
    Popup(String),
    /// 树记录的捕获已失效，平台应释放自己的捕获并清理半完成手势。
    Lost,
}

/// IME 候选点所属的坐标空间与位置。
#[derive(Clone, Debug, PartialEq)]
pub struct PopupImeAnchor {
    /// 候选点所属的键盘/IME 所有者。
    ///
    /// 发布时该值必须与 [`NativePopupStack::focus_owner`] 相同；候选点不能
    /// 指向一个没有键盘/IME 所有权的非焦点弹层。
    pub owner: PopupFocusOwner,
    /// 候选点矩形，使用所有者自己的客户区坐标；当前仅携带退化点。
    pub rect: Rect,
}

/// 一个参与诊断的可见浮层。
///
/// `z_index` 与 [`NativePopupStack::layers`] 的下标严格一致，平台应按该顺序
/// 从底到顶理解层级，不能通过枚举平台窗口反推顺序。
///
/// **出现在这里不等于需要原生表面。** 布局阶段可能选中从某个越界层到栈顶的
/// 连续后缀；只有 `native == true` 的层由平台托管，其余层仍是诊断用的
/// 窗口内 Overlay。
#[derive(Clone, Debug, PartialEq)]
pub struct NativePopupLayer {
    /// 浮层 id（即内部控件 id）。
    pub id: String,
    /// 浮层在主窗口客户区坐标系里的完整矩形，允许超出客户区。
    pub rect: Rect,
    /// 触发控件在主窗口客户区坐标系里的矩形。
    pub anchor: Rect,
    /// 从底到顶的显式层号，等于该层在栈中的下标。
    pub z_index: u32,
    /// 该层是否为模态浮层。
    pub modal: bool,
    /// 该层内是否至少有一个打开且可聚焦的控件。
    pub wants_focus: bool,
    /// 布局阶段是否决定由平台原生表面托管该层。
    ///
    /// 为 `true` 的层必须在快照里形成连续后缀；平台不得再读
    /// [`Popup::is_native`] 重新推导。
    pub native: bool,
}

/// 一次原生浮层栈快照。
///
/// 快照只由 [`UiTree`] 生成，平台后端只能消费它，不能维护第二份浮层顺序、
/// 焦点或 IME 事实源。
#[derive(Clone, Debug, PartialEq)]
pub struct NativePopupStack {
    /// 内容代号。仅当栈内容、顺序、几何或所有权发生变化时递增。
    pub generation: u64,
    /// 从底到顶排列的可见浮层诊断栈。
    ///
    /// 包含所有打开且已有非空矩形的 popup，不只包含原生层。每层带显式
    /// `native` 标志；平台只能托管该标志为 `true` 的连续后缀。
    pub layers: Vec<NativePopupLayer>,
    /// 当前键盘与 IME 所有者。
    ///
    /// 这是实际焦点控件所属的 owner，**不保证是栈顶**。平台不得假设
    /// `focus_owner == layers.last().id`，也不得因此改变树内焦点语义。
    pub focus_owner: PopupFocusOwner,
    /// 当前指针捕获所有者。
    pub pointer_owner: PopupPointerOwner,
    /// 当前 IME 候选点；没有待处理候选点时为 `None`。
    pub ime_anchor: Option<PopupImeAnchor>,
    /// 是否存在打开且可见的模态浮层。
    ///
    /// P1b 后端看到该值为 `true` 时必须把**整栈**回退到窗口内 Overlay，
    /// 不得创建一部分原生表面。
    pub modal_present: bool,
}

/// P1b 允许考虑原生托管的可见浮层上限。
///
/// 可见（打开且测量后非空）浮层超过该数量时，布局会把整栈的 `native`
/// 标志清掉、主窗口继续绘制全部 Overlay；[`UiTree::native_popup_stack`]
/// 同时失败闭合并返回 `None`，后端不得创建部分表面。
pub const MAX_NATIVE_POPUP_LAYERS: usize = 8;

/// 用于 generation 比较的快照内容（不含 generation 自己）。
#[derive(Clone, Debug, PartialEq)]
struct NativePopupStackState {
    layers: Vec<NativePopupLayer>,
    focus_owner: PopupFocusOwner,
    pointer_owner: PopupPointerOwner,
    ime_anchor: Option<PopupImeAnchor>,
    modal_present: bool,
}

/// 挂在 Overlay 层的浮层（菜单/Tooltip/弹窗都用它）。
///
/// 为什么不直接当普通子节点：普通子节点会继承父链的 `push_clip`
/// （滚动容器/面板会裁切），而浮层必须画在窗口最上层、裁切只到视口。
///
/// 浮层有两种宿主方式：窗口内 Overlay（默认）与平台原生弹层表面。
/// 后者仍由本树持有控件、焦点与语义，只把绘制与指针事件交给独立表面。
pub struct Popup {
    id: String,
    widget: Box<dyn Widget>,
    /// 最近一次解析出的触发控件屏幕矩形（弹层据此摆放，放不下会翻转）。
    anchor: Rect,
    /// 可选的动态 owner 绑定；静态锚点浮层为 `None`。
    anchor_binding: Option<PopupAnchorBinding>,
    /// 布局阶段算出的真实矩形（绘制与命中共用它）。
    rect: Rect,
    /// 是否模态：模态时底层控件不接收任何事件（点外部也不会关闭）。
    modal: bool,
    /// 是否由平台原生表面托管；为真时主窗口渲染会跳过它。
    native: bool,
    /// 弹出前的焦点（关闭时还回去）。
    prev_focus: Option<String>,
}

/// 动态锚点相对于 owner 控件的稳定几何关系。
///
/// 打开时若 `anchor` 与 owner 当前矩形完全一致，视为“跟随 owner 整体尺寸”，
/// 之后 owner 缩放时锚点同步缩放（ComboBox/Popover/TooltipHost 的典型形态）；
/// 否则保存相对 owner 左上角的偏移与固定尺寸（MenuBar 单个标题、DatePicker
/// 输入框内按钮等子区域）。
#[derive(Clone, Debug, PartialEq)]
struct PopupAnchorBinding {
    owner: String,
    offset: Pos,
    fixed_size: Size,
    tracks_owner_size: bool,
}

impl PopupAnchorBinding {
    fn new(owner: String, owner_rect: Rect, anchor: Rect) -> Self {
        let tracks_owner_size = anchor == owner_rect;
        Self {
            owner,
            offset: Pos::new(anchor.x - owner_rect.x, anchor.y - owner_rect.y),
            fixed_size: Size::new(anchor.w, anchor.h),
            tracks_owner_size,
        }
    }

    fn resolve(&self, owner_rect: Rect) -> Rect {
        let size = if self.tracks_owner_size {
            owner_rect.size()
        } else {
            self.fixed_size
        };
        Rect::new(
            owner_rect.x + self.offset.x,
            owner_rect.y + self.offset.y,
            size.w,
            size.h,
        )
    }
}

/// 延迟到焦点事务结束后打开的浮层请求，同时携带可选动态 owner。
struct PendingPopupOpen {
    request: crate::widget::PopupRequest,
    anchor_owner: Option<String>,
}

/// 焦点变更事务中延迟的浮层关闭。
///
/// `already_blurred` 记录本次事务里已经收到过 `Focus(false)` 的焦点控件。
/// 如果焦点变更被 veto、旧焦点没有被换掉，延迟关闭不能再派发一次失焦。
struct DeferredPopupClose {
    id: String,
    already_blurred: Option<String>,
}

/// 指针捕获的归属。浮层不在主树路径里，必须单独保存 popup id。
#[derive(Clone, Debug, PartialEq, Eq)]
enum CaptureOwner {
    Main,
    Popup(String),
}

/// 一次指针捕获的完整状态。
///
/// `path` 分别相对主树根或浮层根；`target` 用于校验路径没有因布局增删指向邻居。
#[derive(Clone, Debug)]
struct CaptureState {
    owner: CaptureOwner,
    target: String,
    path: Vec<usize>,
    button: Option<MouseButton>,
    pointer: PointerId,
    kind: PointerKind,
}

/// 非模态浮层点外关闭后的一次"吞掉配对抬起"守卫。
///
/// 按指针身份区分：额外的触摸指针不会误吞鼠标的配对抬起。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DismissGuard {
    pointer: PointerId,
    button: MouseButton,
}

/// 平台尚未确认的一次失效捕获。
///
/// snapshot 每次查询都必须复用同一个 epoch，直到后端显式 ack；否则调用方
/// 先做 debug/render 查询就会把真正的帧边界 Lost 消费掉。
#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingPointerCaptureLoss {
    epoch: u64,
    owner: CaptureOwner,
    target: String,
}

/// 一个显式焦点作用域。
///
/// 作用域把 Tab 遍历与 `set_focus` 限制在 `root_id` 对应的主树子树内；
/// 进入时记录当时的焦点，退出时尽量恢复。`root` 只是 `root_id` 的路径缓存，
/// 结构变化后会按 id 重新解析。
#[derive(Clone, Debug)]
struct FocusScope {
    name: String,
    root_id: String,
    root: Vec<usize>,
    previous_focus: Option<String>,
}

/// 一次控件间拖放会话。
///
/// 只保存**身份与载荷**；指针位置来自事件，目标由每次移动重新命中。
/// 会话不拥有指针捕获——源控件仍自行捕获指针，树只在会话结束时清理状态。
struct DragSession {
    pointer: PointerId,
    button: Option<MouseButton>,
    payload: crate::event::DragPayload,
    source: String,
    target: Option<String>,
}

impl Popup {
    /// 浮层 id（取自内部控件）。
    pub fn id(&self) -> &str {
        &self.id
    }

    /// 浮层当前的屏幕矩形（布局后有效）。
    pub fn rect(&self) -> Rect {
        self.rect
    }

    /// 该浮层是否由平台原生表面托管。
    pub fn is_native(&self) -> bool {
        self.native
    }

    /// 浮层里装的控件（只读）。
    pub fn widget(&self) -> &dyn Widget {
        self.widget.as_ref()
    }

    /// 浮层里装的控件（可变）。
    ///
    /// **逃逸警告**：绕过 `UiTree` 的缓存/索引事务。仅影响像素时仍需手动标脏；改变
    /// 布局、子节点结构或 id 会破坏节点索引与生命周期不变量。优先使用
    /// [`UiTree::with_popup_mut`]，它会在回调后统一标脏并请求重排。
    pub fn widget_mut(&mut self) -> &mut dyn Widget {
        self.widget.as_mut()
    }

    /// 是否模态。
    pub fn is_modal(&self) -> bool {
        self.modal
    }
}

/// 索引表里的一条：布局后的矩形 + 该节点的墨迹边距（像素）。
///
/// 两者总是一起被读写（脏区外扩要用墨迹、命中/绘制要用矩形），合成一张表省掉
/// 每节点一次哈希插入与一次查询，也不会再出现"漏写其中一张"的状态不同步。
#[derive(Clone, Copy, Debug, Default)]
pub struct NodeData {
    /// 布局后的屏幕矩形。
    pub rect: Rect,
    /// 墨迹边距（`Widget::ink_overflow` 的结果，拿不到时退回树级常数）。
    pub ink: f32,
}

/// 浮层子树在布局索引中登记的墨迹边距最大值。
///
/// 浮层关闭（或移动前）用它清理旧像素：主题投影/模糊 halo 可能由根或任意
/// 后代声明，且远大于树级默认边距。`layout` 末尾已把浮层整棵子树写入
/// `nodes`，按节点键取最大值即可，不需要重新测量。
fn indexed_subtree_ink_margin(root: &dyn Widget, nodes: &FastMap<u64, NodeData>) -> Option<f32> {
    fn visit(node: &dyn Widget, nodes: &FastMap<u64, NodeData>, max_ink: &mut Option<f32>) {
        if let Some(data) = nodes.get(&crate::layout::key_of(node)) {
            if data.ink.is_finite() && data.ink > 0.0 {
                *max_ink = Some(max_ink.map_or(data.ink, |ink: f32| ink.max(data.ink)));
            }
        }
        for child in node.children() {
            visit(child.as_ref(), nodes, max_ink);
        }
    }
    let mut max_ink = None;
    visit(root, nodes, &mut max_ink);
    max_ink
}

/// 现场遍历浮层子树求最大墨迹边距（布局期“新几何”一侧）。
///
/// 与 [`indexed_subtree_ink_margin`] 相对：索引表记录的是上一轮布局结果，
/// 这里按当前 widget 与 metrics 重新取，二者取较大值即可覆盖新旧位置的外溢。
fn measured_subtree_ink_margin(
    root: &dyn Widget,
    metrics: &dyn TextMetrics,
    default_ink: f32,
) -> f32 {
    let mut max_ink = root.ink_overflow(metrics).unwrap_or(default_ink);
    if !max_ink.is_finite() {
        max_ink = default_ink;
    }
    for child in root.children() {
        max_ink = max_ink.max(measured_subtree_ink_margin(
            child.as_ref(),
            metrics,
            default_ink,
        ));
    }
    max_ink
}

/// 显式开启后的调试 trace 容量。
const DEBUG_TRACE_CAPACITY: usize = 128;

#[derive(Debug)]
struct DebugTraceEntry {
    sequence: u64,
    category: &'static str,
    target: Option<String>,
    action_name: Option<String>,
    result: EventResult,
    command_count: usize,
    focus_before: Option<String>,
    focus_after: Option<String>,
    shortcut: Option<DebugShortcutTrace>,
}

/// 快捷键兜底阶段写入 trace 的轻量记录；不持有命令，避免复制 `Command::args`。
#[derive(Clone, Copy, Debug)]
struct ShortcutDispatch {
    index: usize,
    dispatched: bool,
    suppressed_reason: Option<ShortcutSuppression>,
}

#[derive(Clone, Copy, Debug)]
enum ShortcutSuppression {
    RepeatDisabled,
}

impl ShortcutSuppression {
    fn as_str(self) -> &'static str {
        match self {
            Self::RepeatDisabled => "repeatDisabled",
        }
    }
}

#[derive(Debug)]
struct DebugShortcutTrace {
    index: usize,
    binding: String,
    repeat: bool,
    dispatched: bool,
    suppressed_reason: Option<&'static str>,
    command: crate::json::Json,
}

/// 一条脱敏的 action/event trace 摘要。
///
/// 只暴露 Inspector 时间线需要的字段；`target`、动作参数、文本与语义值都不包含。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugTraceEntrySummary {
    /// 环形 trace 内的递增序号。
    pub sequence: u64,
    /// 事件类别。
    pub category: &'static str,
    /// 可选动作名。
    pub action_name: Option<String>,
    /// 本次事件是否改变焦点。
    pub focus_changed: bool,
    /// 本次事件产生的命令数量。
    pub command_count: usize,
}

/// `UiTree::debug_trace_summary` 的只读结果。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DebugTraceSummary {
    /// trace 是否启用。
    pub enabled: bool,
    /// 环形缓冲容量；未启用时为 0。
    pub capacity: usize,
    /// 当前缓冲条目总数（不受 `limit` 影响）。
    pub entry_count: usize,
    /// 因容量上限丢弃的条目数。
    pub dropped: u64,
    /// 最近 `limit` 条，按时间从旧到新排列。
    pub entries: Vec<DebugTraceEntrySummary>,
}

#[derive(Debug)]
struct DebugTraceState {
    entries: VecDeque<DebugTraceEntry>,
    capacity: usize,
    next_sequence: u64,
    dropped: u64,
}

impl DebugTraceState {
    fn new() -> Self {
        Self {
            entries: VecDeque::with_capacity(DEBUG_TRACE_CAPACITY),
            capacity: DEBUG_TRACE_CAPACITY,
            next_sequence: 0,
            dropped: 0,
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.next_sequence = 0;
        self.dropped = 0;
    }

    fn push(&mut self, mut entry: DebugTraceEntry) {
        if self.entries.len() == self.capacity {
            self.entries.pop_front();
            self.dropped = self.dropped.saturating_add(1);
        }
        self.next_sequence = self.next_sequence.saturating_add(1);
        entry.sequence = self.next_sequence;
        self.entries.push_back(entry);
    }
}

/// 焦点请求失败的原因。
///
/// `UiTree::set_focus` 不会把“找不到、不可聚焦、被控件或作用域拒绝”压成一个
/// `false`；调用方可以据此给出准确诊断。`Vetoed` 覆盖控件 `ctx.veto_focus()`、
/// Modal 作用域限制、关闭子树和焦点事务重入等策略性拒绝。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusError {
    /// 目标 id 不存在于主树或打开的浮层中。
    NotFound,
    /// 目标存在，但不可聚焦、已禁用，或属于已关闭的浮层。
    NotFocusable,
    /// 目标或旧焦点控件拒绝了这次变更。
    Vetoed,
}

impl std::fmt::Display for FocusError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => f.write_str("focus target not found"),
            Self::NotFocusable => f.write_str("focus target is not focusable"),
            Self::Vetoed => f.write_str("focus change was vetoed"),
        }
    }
}

impl std::error::Error for FocusError {}

/// [`UiTree::try_new`] / [`UiTree::try_replace_root`] 的重复 Widget id 错误。
///
/// `ids` 按首次发现顺序去重；正常应始终为空。错误发生时旧树、浮层和索引都保持
/// 原状，调用方可以记录诊断并继续使用旧树，或修正新树后重试。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DuplicateWidgetIds {
    ids: Vec<String>,
}

impl DuplicateWidgetIds {
    fn new(ids: Vec<String>) -> Self {
        Self { ids }
    }

    /// 重复出现的 Widget id（按首次发现顺序去重）。
    pub fn ids(&self) -> &[String] {
        &self.ids
    }

    /// 取出重复 id 列表。
    pub fn into_ids(self) -> Vec<String> {
        self.ids
    }
}

impl std::fmt::Display for DuplicateWidgetIds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.ids.as_slice() {
            [id] => write!(f, "duplicate widget id `{id}`"),
            ids => write!(
                f,
                "duplicate widget ids: {}",
                ids.iter()
                    .map(|id| format!("`{id}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
}

impl std::error::Error for DuplicateWidgetIds {}

/// 一次 Tab 键的框架路由结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabRoute {
    /// 放行浏览器默认 Tab（焦点离开 canvas）。
    Leave,
    /// 把 Tab 交给当前焦点控件（`wants_tab()`）。
    Widget,
    /// 由框架在树内移动焦点。
    Traverse,
}

/// Runtime-facing command with its timer cancellation guard still attached.
///
/// This exists so the event loop can check cancellation immediately before each
/// `Host::command` call. Dispatching a whole batch first would allow the first
/// command to cancel a shared token while later commands from the same due batch
/// still execute.
#[doc(hidden)]
#[derive(Debug)]
pub struct DrainedCommand {
    command: crate::command::Command,
    cancel: Option<TaskCancellation>,
}

impl DrainedCommand {
    /// Whether the originating task was cancelled after it became due.
    pub fn is_cancelled(&self) -> bool {
        self.cancel
            .as_ref()
            .is_some_and(TaskCancellation::is_cancelled)
    }

    /// Consume the wrapper and return the application command.
    pub fn into_command(self) -> crate::command::Command {
        self.command
    }
}

#[derive(Debug)]
struct PendingCommand {
    command: crate::command::Command,
    cancel: Option<TaskCancellation>,
    generation: u64,
}

impl PendingCommand {
    fn untracked(command: crate::command::Command, generation: u64) -> Self {
        Self {
            command,
            cancel: None,
            generation,
        }
    }

    fn is_cancelled(&self) -> bool {
        self.cancel
            .as_ref()
            .is_some_and(TaskCancellation::is_cancelled)
    }
}

#[derive(Debug)]
struct TaskCancellation {
    cancel: crate::timer::CancelToken,
    shared_cancel: Option<crate::timer::CancelToken>,
}

impl TaskCancellation {
    fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
            || self
                .shared_cancel
                .as_ref()
                .is_some_and(crate::timer::CancelToken::is_cancelled)
    }
}

/// 控件内部状态快照：节点 id → 控件自己定义的状态对象。
///
/// 只包含 [`Widget::save_state`] 返回 `Some` 的真实主树控件；浮层、
/// 虚拟无障碍节点和未实现状态迁移的控件不会出现在表中。
pub type WidgetStateMap = std::collections::BTreeMap<String, Box<dyn std::any::Any>>;

/// UI 树：持有根节点、索引、焦点、脏区、浮层与动画。**所有状态变更都从这里发起**，组件本身不持有跨帧状态。
pub struct UiTree {
    /// 待释放的纹理（卸载时收集，下一帧渲染时交给后端）。
    pending_texture_releases: Vec<crate::image::TextureId>,
    /// **DPI 缩放**（最近一次 `layout()` 从 `metrics.scale()` 取）。
    ///
    /// 为何要存：事件分发（`event` / `send_focus`）拿不到 `metrics`，
    /// 但命中测试需要与绘制同一个尺寸。存在这里后拷贝进 `EventCtx`。
    scale: f32,
    /// 平台双击判定间隔。
    ///
    /// 桌面运行时从系统设置读取后注入；没有平台值的宿主继续使用
    /// [`DEFAULT_DOUBLE_CLICK_WINDOW`]。事件分发时拷贝进 `EventCtx`。
    double_click_window: Duration,
    /// **树级墨迹边距**（像素）：按 `TextStyle::default()`（16px）算出的兜底值。
    ///
    /// 只用于"拿不到节点"的脏区路径（`invalidate_rect` / 广播矩形 / 尚未布局的节点）。
    /// 有 id 的路径一律走 `node_ink_margin` 里的 per-node 值 —— 树级常数套到 24/48px
    /// 标题上会不够（实测 48px 需要 13.9px，而树级只有 4.63px）。
    ink_margin: f32,

    /// **上一次 Tick 广播时 `wants_tick() == true` 的节点数**。
    ///
    /// 为何要存：`run_loop` 要据此决定 Tick 节拍（16ms 还是 idle_wait）。
    /// 若只看"上一帧有没有呈现"，闲置的 Spinner/Skeleton 会被当成无事可做
    /// → Tick 100ms 一次 → 动画 10fps。
    tick_subscribers: usize,
    /// 活动中的动画（key → 动画）。**同 key 重新设置即打断旧动画**。
    animations: Vec<ActiveAnim>,
    /// 由共享帧时钟推进的一次性任务。
    timers: Vec<crate::timer::ScheduledTask>,
    /// 下一个定时任务 id。
    next_timer_id: u64,
    /// 本树的 Timer 所有权标记。两棵树即使从同一起点生成相同 id，也不能
    /// 通过对方返回的 Timer 句柄取消本树任务。
    timer_owner: Arc<()>,
    /// 当前是否处在 runtime 标记的事件处理帧内。
    ///
    /// 直接调用 `tick_animations` 的库调用方不会被这个状态影响；只有 runtime
    /// 在消化一批事件前调用 [`Self::begin_frame`] 后，期间新调度的非零延迟任务
    /// 才跳过本帧 `dt`。
    timer_frame_active: bool,
    /// 当前事件帧的起点。任务调度时据此记录帧内偏移；下一帧推进只扣
    /// `dt - schedule_offset`。
    timer_frame_started_at: Option<Instant>,
    /// 当前事件帧序号。每次 [`Self::begin_frame`] 递增；任务记录调度时的序号，
    /// 从而在本帧 `tick_animations` 之后仍能保持“尚未开始计时”。
    timer_frame_seq: u64,
    /// 最近一次帧时钟推进的时间点。
    ///
    /// `begin_frame` 写入当前帧起点；直接调用 `tick_animations` 的嵌入方由
    /// `tick_animations` 写入。这样即使任务在帧边界之外调度，也只需要从调度
    /// 时刻开始扣减时间，而不是把调度前已经流逝的 `dt` 一并算进去。
    timer_last_tick_at: Option<Instant>,
    root: Box<dyn Widget>,
    /// 应用级 live announcement 历史（最新的在末尾）。
    announcements: Vec<Announcement>,
    /// 公告序号；清空历史也不回退，保证同一进程内不重复。
    announcement_seq: u64,
    /// Overlay 层的浮层（按开启顺序，后开的在上）。
    popups: Vec<Popup>,
    /// 浮层宿主策略；默认窗口内，平台可按需切换为原生表面。
    popup_hosting: PopupHosting,
    /// 原生浮层栈的内容代号。
    native_popup_stack_generation: u64,
    /// 上一次原生浮层栈快照内容，用于稳定 generation 差分。
    last_native_popup_stack: Option<NativePopupStackState>,
    /// 上一次原生快照里发布的失效捕获 epoch（用于 generation 差分）。
    last_native_pointer_capture_loss_epoch: Option<u64>,
    /// 当前待平台确认的失效捕获；`native_popup_stack` 只发布、不清除。
    pending_pointer_capture_loss: Option<PendingPointerCaptureLoss>,
    /// 失效捕获 epoch；每次出现新的失效捕获才递增，重复查询保持稳定。
    pointer_capture_loss_epoch: u64,
    focus: Option<String>,
    /// 结构变化后暂时失去树路径的焦点 id 与实例代号。
    ///
    /// DockLayout 隐藏面板会先把子控件移出 `children()`，下一帧才请求布局。
    /// 此时 `find_path` 已找不到它，无法立刻把 `Focus(false)` 发给仍由 Dock
    /// 持有的控件。这里按发生顺序暂存；目标重新挂回且实例代号一致时补发一次
    /// 失焦，清理控件内部的 `focused` 镜像。
    pending_focus_blurs: Vec<(String, u64)>,
    /// 应用级快捷键注册表；焦点控件未消费的键盘事件按注册顺序匹配。
    shortcuts: Vec<crate::shortcut::Shortcut>,
    viewport: Size,
    /// **节点索引表**：`缓存键 → (矩形, 墨迹边距)`。
    ///
    /// 为什么两张表合成一张：`rect_of` / 命中测试 / 脏区外扩 / 绘制剪枝**都按同一个键**
    /// 查，原来要维护 `rects` 与 `node_ink_margin` 两份、每节点两次哈希插入；合成一张后
    /// 每节点一次插入、一次查询，而且不会出现"一张更新了另一张忘了"（墨迹表写回曾漏过，
    /// 表现为大字号文本局部重绘留残影）。
    nodes: FastMap<u64, NodeData>,
    /// 上一轮索引表的**备用缓冲**（布局末尾与 `nodes` 交换，零分配）。
    spare: FastMap<u64, NodeData>,
    /// 组件在本轮分发中产生的命令，等待 `drain_commands` 处理。
    pending: Vec<PendingCommand>,
    /// 当前主树的命令代际。
    ///
    /// `replace_root` 会切换代际，使旧树卸载/失焦期间产生的命令不能在新 registry
    /// 上被误当成真实用户操作执行。
    command_generation: u64,
    /// 布局记忆化 + 脏传播。
    cache: crate::layout::LayoutCache,
    /// 上一轮布局使用的度量身份（DPI 缩放 + 字体代次）。
    ///
    /// 视口不变但缩放/字体变化时，旧布局缓存不能继续命中；同时整棵树
    /// 的绘制结果都失效，必须整窗重绘。`None` = 尚未布局过。
    layout_metric_identity: Option<crate::layout::MetricIdentity>,
    /// 本帧待重绘区域。
    dirty: DirtyRegion,
    /// 框架统一维护的悬停节点。
    hovered: Option<String>,
    /// 指针捕获表：每个指针至多一条；owner 决定路径相对主树还是浮层。
    captures: Vec<CaptureState>,
    /// 活动中的控件间拖放会话（至多一个）。
    drag: Option<DragSession>,
    /// 最近一次位置事件的客户区坐标（拖放会话建立时用来派发 `DragStart`）。
    pointer_pos: Option<Pos>,
    /// 非模态浮层点外关闭后，吞掉配对 MouseUp，避免穿透背景。
    dismiss_guards: Vec<DismissGuard>,
    /// 当前按住按钮；捕获请求发生在 MouseDown 时用它记录按钮。
    pointer_button: Option<MouseButton>,
    /// 当前焦点的来源（键盘/指针/程序化）；无焦点时为 `None`。
    focus_source: Option<FocusSource>,
    /// 当前焦点是否应显示焦点环（`:focus-visible`）。
    focus_visible: bool,
    /// 最近一次事件派发是否有处理器取消了默认动作。
    last_dispatch_default_prevented: bool,
    /// 绘制/命中顺序（按层稳定排序）。
    paint_order: Vec<PaintEntry>,
    /// 最上层 Modal 的路径（焦点作用域 + 点击吞噬判定）。
    modal_root: Option<Vec<usize>>,
    /// 显式焦点作用域栈（最内层在末尾）。Modal 存在时 Modal 优先。
    focus_scopes: Vec<FocusScope>,
    /// 焦点节点路径缓存（键盘事件零分配）。
    focus_path: Option<Vec<usize>>,
    /// 复用的事件路径缓冲，避免每次鼠标移动都分配。
    path_buf: Vec<usize>,
    /// 复用的 `EventCtx::target` 缓冲。
    ///
    /// 高频事件结束时把目标 id 归还到这里；下一次派发只覆盖内容、保留容量。
    target_buf: String,
    /// 复用的 `EventCtx.focus` 快照缓冲。
    focus_buf: Option<String>,
    /// 组件请求的 IME 候选窗位置（应用层取走后清空）。
    pending_ime: Option<Pos>,
    /// 最近一次 `pending_ime` 属于主窗口还是哪个浮层。
    pending_ime_owner: Option<PopupFocusOwner>,
    /// 焦点变更重入保护。
    in_focus_change: bool,
    /// 焦点事件里请求的浮层关闭；等焦点提交后才能安全拆树。
    deferred_popup_closes: Vec<DeferredPopupClose>,
    /// 焦点事件里请求的新浮层；等焦点提交后再构造和挂载。
    deferred_popup_requests: Vec<PendingPopupOpen>,
    /// 避免延迟浮层操作在嵌套焦点事务中递归重入。
    flushing_popup_ops: bool,
    /// Tab 遍历顺序（前序、只含 focusable，受 Modal 与显式焦点作用域限制）。
    focus_order: Vec<Vec<usize>>,
    /// Tab 到边界时是否回绕。默认 `true`；Web 安装时置 `false`。
    tab_wrap: bool,
    /// 语义订阅（RPC push）。
    subscriptions: Vec<Subscription>,
    /// 响应式失效队列（Signal 变化 → 节点标脏）。
    invalidation_queue: crate::signal::Invalidation,
    /// 后台线程用的标脏句柄（`Send + Sync`；**不持有树**，因此可跨线程）。
    external: crate::invalidate::InvalidationHandle,
    /// 结构性变化（增删节点）后置位：主循环据此决定这一帧是否要 layout。
    layout_requested: bool,
    /// 广播事件（`Tick` 等）中"要求重绘"节点的矩形（复用缓冲，避免每帧分配）。
    broadcast_rects: Vec<Rect>,
    /// 本次事件里**真正返回 Relayout** 的节点 id。
    ///
    /// 为什么不是 `target`：滚动事件命中的是行/子控件，请求重排的是外层容器。
    /// 只按命中目标标脏会把脏区标到错误的位置（实测：滚动只标了 20px 高的一行）。
    relayout_from: Option<String>,
    /// 每个 id 的实例代号：`add_node` 时递增，用于识别 id 复用。
    generations: HashMap<String, u64>,
    /// 自增代号源。
    next_generation: u64,
    /// 上次观察到的语义面 `(generation, hash)`。
    last_semantic: HashMap<String, (u64, u64)>,
    /// 框架维护的 revision 计数器（与组件自己的 `revision()` 相加）。
    rev: HashMap<String, u64>,
    /// 待检查语义的节点：dispatch 触及的 + Signal 失效的。
    pending_semantic: std::collections::HashSet<String>,
    /// 默认关闭的调试 trace；`None` 保证关闭热路径不分配。
    debug_trace: Option<DebugTraceState>,
}

/// 一个活动中的动画项。
pub struct ActiveAnim {
    /// 属性标识（同一个 key 只能有一个动画）
    pub key: u64,
    /// 动画本体
    pub anim: crate::animation::Animate,
    /// 需要重绘的节点（`None` = 不标脏任何节点）
    pub node: Option<String>,
    /// 完成回调（只调一次）
    pub on_complete: Option<Box<dyn FnOnce() + Send>>,
}

impl UiTree {
    /// 启动一个动画。
    ///
    /// 输入：`key`（属性标识）、`anim`、`node`（需重绘的节点 id）。
    /// 行为：**同 key 的旧动画被立即取代**（不会两个同时写同一属性）。
    /// 副作用：若节点存在则标脏它。
    pub fn animate(
        &mut self,
        key: u64,
        anim: crate::animation::Animate,
        node: Option<&str>,
    ) -> &mut crate::animation::Animate {
        if let Some(pos) = self.animations.iter().position(|a| a.key == key) {
            self.animations.remove(pos);
        }
        self.animations.push(ActiveAnim {
            key,
            anim,
            node: node.map(|s| s.to_string()),
            on_complete: None,
        });
        if let Some(n) = node {
            self.invalidate(n);
        }
        let last = self.animations.len() - 1;
        &mut self.animations[last].anim
    }

    /// 标记一帧事件处理的开始。
    ///
    /// runtime 在消化一批原始事件前调用它。这样事件回调、Host idle 或组件命令
    /// 在本帧新调度的非零延迟任务不会被本帧的 `dt` 提前扣减；任务仍会在下一帧
    /// 按完整延迟进入计时，`next_timer_wait_after` 也不会让主循环提前唤醒。
    ///
    /// 直接调用 [`Self::tick_animations`] 的调用方无需调用本方法；未标记时
    /// 保持原有的“按传入 `dt` 累积”语义。
    pub fn begin_frame(&mut self) {
        self.timer_frame_active = true;
        self.timer_frame_started_at = Some(Instant::now());
        self.timer_last_tick_at = self.timer_frame_started_at;
        self.timer_frame_seq = self.timer_frame_seq.wrapping_add(1);
    }

    /// 标记一帧事件处理的结束。
    ///
    /// runtime 在每帧所有退出路径（正常、关闭、错误）都必须调用它。清理后，
    /// 本帧调度的任务不再依赖下一次 `begin_frame` 才能开始计时；直接调用
    /// `tick_animations` 的库调用方也不会因为遗漏下一次帧边界而永久卡住。
    pub fn end_frame(&mut self) {
        self.timer_frame_active = false;
        self.timer_frame_started_at = None;
    }

    /// 推进定时任务与所有动画一帧。
    ///
    /// 返回：`true` = 还有活动动画或本帧有任务到期；`false` = 本帧没有
    /// 动画/任务工作。**尚未到期的定时任务不算 `true`**；主循环应通过
    /// [`Self::next_timer_remaining`] 安排到最近 deadline 的唤醒，而不是
    /// 因远期任务持续按 16ms 空转。
    ///
    /// 副作用：到期任务会被派发；每个未完成动画会标脏它的节点；
    /// 完成项被移除并触发回调。
    pub fn tick_animations(&mut self, dt: std::time::Duration) -> bool {
        if !self.timer_frame_active {
            self.timer_last_tick_at = Some(Instant::now());
        }
        let timer_work = self.advance_timers(dt);
        // 先推进所有动画（不碰 self 的其他字段，避免借用冲突）
        let mut dirty_nodes: Vec<String> = Vec::new();
        // **popup 动画需要全帧重绘**：
        // popup 在 `push_popup` 里用 `node = None` 启动开启动画（它不在普通节点索引里），
        // 而标脏只能按 node id 进行 → 动画虽然在走，**却没有任何东西变脏**，
        // 于是下一帧直接 Skip Present；弹层的组透明度/缩放进度就永远停在
        // 第一帧的值上。
        let mut popup_animating = false;
        for a in self.animations.iter_mut() {
            let running = a.anim.tick(dt);
            if let Some(n) = a.node.clone() {
                dirty_nodes.push(n);
            } else if running {
                popup_animating = true;
            }
            let _ = running;
        }
        if popup_animating {
            self.dirty = DirtyRegion::full();
        }
        // 再把完成的项搬出来（FnOnce 回调需要拥有权）
        let mut completed: Vec<ActiveAnim> = Vec::new();
        let mut kept: Vec<ActiveAnim> = Vec::new();
        for a in std::mem::take(&mut self.animations) {
            if a.anim.is_done() {
                completed.push(a);
            } else {
                kept.push(a);
            }
        }
        let still_running = !kept.is_empty();
        self.animations = kept;

        for n in dirty_nodes {
            self.invalidate(&n);
        }
        // **popup 动画的尾帧**：`node == None` 的动画属于浮层，它们不在普通节点索引里，
        // 所以上面的 `invalidate(n)` 永远命中不到它们。完成时不标脏的话，最后一帧的
        // 淡入/缩放值会停在屏幕上，形成"半透明残影"。
        let mut popup_finished = false;
        for mut a in completed {
            match a.node.as_deref() {
                Some(n) => self.invalidate(n),
                None => popup_finished = true,
            }
            if let Some(cb) = a.on_complete.take() {
                cb();
            }
        }
        if popup_finished {
            // 弹层完成帧必须**整窗重绘**：遮罩层与弹层覆盖的区域可能不在任何局部脏区内。
            self.invalidate_all();
        }
        still_running || timer_work
    }

    /// 调度一个一次性任务，由后续 [`Self::tick_animations`] 的相对时间推进。
    ///
    /// 任务到期时：`Command::Node` 变成目标节点的 `UiEvent::Action`；
    /// `Command::App` 进入 [`Self::drain_commands`] 队列。目标节点不存在时
    /// 该节点任务被丢弃，不产生 panic。
    pub fn schedule_task(&mut self, task: crate::timer::UiTask) -> crate::timer::Timer {
        let id = self.next_timer_id.max(1);
        self.next_timer_id = self.next_timer_id.saturating_add(1);
        let (command, remaining, cancel, shared_cancel) = task.into_parts();
        let (scheduled_frame, schedule_offset) = if remaining.is_zero() {
            (None, std::time::Duration::ZERO)
        } else {
            let tick_at = if self.timer_frame_active {
                self.timer_frame_started_at.or(self.timer_last_tick_at)
            } else {
                self.timer_last_tick_at
            };
            let offset = tick_at
                .map(|started| Instant::now().saturating_duration_since(started))
                .unwrap_or_default();
            let scheduled_frame = self.timer_frame_active.then_some(self.timer_frame_seq);
            (scheduled_frame, offset)
        };
        let timer = crate::timer::Timer::new(
            id,
            Arc::clone(&self.timer_owner),
            cancel.clone(),
            shared_cancel.clone(),
        );
        self.timers.push(crate::timer::ScheduledTask {
            id,
            remaining,
            command,
            cancel,
            shared_cancel,
            schedule_offset,
            scheduled_frame,
        });
        timer
    }

    /// 取消并立即移除一个尚未到期的任务。
    ///
    /// 返回 `true` 表示该 id 仍在队列中；已经触发或因目标缺失等原因被移除
    /// 的任务返回 `false`。注意：尚未触发但已到 deadline 的任务仍可能返回
    /// `true`，直到下一次 `tick_animations` 派发它。
    pub fn cancel_timer(&mut self, timer: &crate::timer::Timer) -> bool {
        if !Arc::ptr_eq(&self.timer_owner, timer.owner()) {
            return false;
        }
        let before = self.timers.len();
        let id = timer.id();
        self.timers.retain(|task| task.id != id);
        let removed = self.timers.len() != before;
        // Due tasks are moved out of `self.timers` before their batch is
        // dispatched (or drained into `pending`). In that window `retain`
        // cannot find them, but cancellation must still be visible to the
        // due-loop / DrainedCommand checks through the shared task token.
        timer.cancel();
        removed
    }

    /// 尚未取消的定时任务数量。
    pub fn pending_timer_count(&self) -> usize {
        self.timers
            .iter()
            .filter(|task| !task.is_cancelled())
            .count()
    }

    /// 是否存在尚未取消的定时任务。
    pub fn has_pending_timers(&self) -> bool {
        self.timers.iter().any(|task| !task.is_cancelled())
    }

    /// 最近一个未取消定时任务的剩余时间。
    ///
    /// 返回 `None` 表示当前没有待执行任务。桌面事件循环用它把空闲等待
    /// 夹到最近 deadline；远期任务因此只唤醒一次，不会持续进入 16ms 档。
    pub fn next_timer_remaining(&self) -> Option<std::time::Duration> {
        self.timers
            .iter()
            .filter(|task| !task.is_cancelled())
            .map(|task| task.remaining)
            .min()
    }

    /// 最近任务在已经过去 `elapsed` 后的实际剩余等待时间。
    ///
    /// `next_timer_remaining` 是上一次 `tick_animations` 后的相对值；事件循环
    /// 可能在本帧工作结束后才读取它。对已经被帧时钟推进过的任务，等待值应
    /// 扣掉这段已流逝时间。当前帧仍在 active 时，本帧刚调度的任务必须保留
    /// 完整 delay；`end_frame` 之后，则只扣除调度之后的那部分流逝时间，
    /// 避免把上一帧调度前的等待也计入，同时不丢失调度后已经过的时间。
    pub fn next_timer_wait_after(
        &self,
        elapsed: std::time::Duration,
    ) -> Option<std::time::Duration> {
        self.timers
            .iter()
            .filter(|task| !task.is_cancelled())
            .map(|task| {
                if self.timer_frame_active && task.scheduled_frame == Some(self.timer_frame_seq) {
                    task.remaining
                } else {
                    task.remaining
                        .saturating_sub(elapsed.saturating_sub(task.schedule_offset))
                }
            })
            .min()
    }

    fn advance_timers(&mut self, dt: std::time::Duration) -> bool {
        if self.timers.is_empty() {
            return false;
        }
        let mut due = Vec::new();
        let mut kept = Vec::with_capacity(self.timers.len());
        for mut task in std::mem::take(&mut self.timers) {
            if task.is_cancelled() {
                continue;
            }
            if self.timer_frame_active && task.scheduled_frame == Some(self.timer_frame_seq) {
                kept.push(task);
                continue;
            }
            task.scheduled_frame = None;
            let effective_dt = dt.saturating_sub(task.schedule_offset);
            task.schedule_offset = std::time::Duration::ZERO;
            task.remaining = task.remaining.saturating_sub(effective_dt);
            if task.remaining.is_zero() {
                due.push(task);
            } else {
                kept.push(task);
            }
        }
        self.timers = kept;
        let mut worked = false;
        for task in due {
            // A previous callback in this same due batch may have cancelled a
            // shared token. Re-check immediately before dispatching each item.
            if task.is_cancelled() {
                continue;
            }
            let crate::timer::ScheduledTask {
                command,
                cancel,
                shared_cancel,
                ..
            } = task;
            match command {
                crate::command::Command::Node {
                    target,
                    action,
                    args,
                } => {
                    let _ = self.dispatch_to(&target, &UiEvent::Action { name: action, args });
                    worked = true;
                }
                command => {
                    self.pending.push(PendingCommand {
                        command,
                        cancel: Some(TaskCancellation {
                            cancel,
                            shared_cancel,
                        }),
                        generation: self.command_generation,
                    });
                    worked = true;
                }
            }
        }
        worked
    }

    /// 挂一个"完成回调"到已存在的动画上。
    ///
    /// 输入：`key`、`cb`（动画完成时调一次）。
    /// 行为：若 key 不存在则**忽略**（回调丢失比 panic 安全）。
    pub fn set_animation_on_complete(&mut self, key: u64, cb: Box<dyn FnOnce() + Send>) {
        if let Some(a) = self.animations.iter_mut().find(|a| a.key == key) {
            a.on_complete = Some(cb);
        }
    }

    /// 某个 key 的动画当前值（`None` = 该属性没有动画）。
    pub fn animation_value(&self, key: u64) -> Option<f32> {
        self.animations
            .iter()
            .find(|a| a.key == key)
            .map(|a| a.anim.value())
    }

    /// 当前活动动画数量（诊断与测试用）。
    pub fn active_animation_count(&self) -> usize {
        self.animations.len()
    }

    /// 用根节点建一棵树；发现重复 Widget id 时 panic。
    ///
    /// **副作用**：递归调用每个节点的 `on_mount`（Signal 的 `bind()` 靠它自动订阅），
    /// 并为整棵树分配初始 generation、登记待检查的语义基线。重复 id 校验发生在任何
    /// `on_mount` 之前。
    ///
    /// 初始状态是"未布局"（`viewport == Size::ZERO`），调用方必须随后调
    /// `layout(viewport, metrics)`，否则 `rect_of()` 全为空。
    ///
    /// # Panics
    ///
    /// 根子树内存在重复 Widget id 时 panic。需要可恢复诊断时使用
    /// [`Self::try_new`]；也可先用 [`Self::duplicate_ids_in`] 预检。
    pub fn new(root: Box<dyn Widget>) -> Self {
        Self::try_new(root).unwrap_or_else(|error| panic!("UiTree::new: {error}"))
    }

    /// 用根节点建一棵树；重复 Widget id 返回 [`DuplicateWidgetIds`]。
    ///
    /// 与 [`Self::new`] 相比不 panic，且校验先于 `on_mount`，失败时不会留下只挂载了
    /// 一半的树。
    pub fn try_new(root: Box<dyn Widget>) -> Result<Self, DuplicateWidgetIds> {
        let duplicates = Self::duplicate_ids_in(root.as_ref());
        if !duplicates.is_empty() {
            return Err(DuplicateWidgetIds::new(duplicates));
        }
        let mut this = Self {
            tick_subscribers: 0,
            animations: Vec::new(),
            timers: Vec::new(),
            next_timer_id: 1,
            timer_owner: Arc::new(()),
            timer_frame_active: false,
            timer_frame_started_at: None,
            timer_frame_seq: 0,
            timer_last_tick_at: None,
            pending_texture_releases: Vec::new(),
            scale: 1.0,
            double_click_window: DEFAULT_DOUBLE_CLICK_WINDOW,
            ink_margin: 0.0,
            root,
            announcements: Vec::new(),
            announcement_seq: 0,
            popups: Vec::new(),
            popup_hosting: PopupHosting::InWindow,
            native_popup_stack_generation: 0,
            last_native_popup_stack: None,
            last_native_pointer_capture_loss_epoch: None,
            pending_pointer_capture_loss: None,
            pointer_capture_loss_epoch: 0,
            focus: None,
            pending_focus_blurs: Vec::new(),
            shortcuts: Vec::new(),
            viewport: Size::ZERO,
            nodes: fast_map(),
            spare: fast_map(),
            pending: Vec::new(),
            command_generation: 0,
            cache: crate::layout::LayoutCache::new(),
            layout_metric_identity: None,
            // 首帧必须整窗绘制
            dirty: DirtyRegion::full(),
            hovered: None,
            captures: Vec::new(),
            drag: None,
            pointer_pos: None,
            dismiss_guards: Vec::new(),
            pointer_button: None,
            focus_source: None,
            focus_visible: true,
            last_dispatch_default_prevented: false,
            paint_order: Vec::new(),
            modal_root: None,
            focus_scopes: Vec::new(),
            focus_path: None,
            path_buf: Vec::new(),
            target_buf: String::new(),
            focus_buf: None,
            pending_ime: None,
            pending_ime_owner: None,
            in_focus_change: false,
            deferred_popup_closes: Vec::new(),
            deferred_popup_requests: Vec::new(),
            flushing_popup_ops: false,
            focus_order: Vec::new(),
            tab_wrap: true,
            subscriptions: Vec::new(),
            invalidation_queue: crate::signal::Invalidation::new(),
            external: crate::invalidate::InvalidationHandle::new(),
            layout_requested: false,
            broadcast_rects: Vec::new(),
            relayout_from: None,
            generations: HashMap::new(),
            next_generation: 1,
            last_semantic: HashMap::new(),
            rev: HashMap::new(),
            pending_semantic: std::collections::HashSet::new(),
            debug_trace: None,
        };

        // 初始树也要触发 on_mount：bind() 的 Signal 才能自动订阅
        let invalidation = this.invalidation_queue.clone();
        mount_recursive(this.root.as_mut(), &invalidation);
        // 给初始树分配 generation 并登记待建基线（首帧不 bump）
        let gen = this.next_generation;
        this.next_generation += 1;
        let ids = collect_ids(this.root.as_ref());
        for id in ids {
            this.generations.insert(id.clone(), gen);
            this.pending_semantic.insert(id);
        }
        Ok(this)
    }

    /// 设置平台双击判定间隔。
    ///
    /// `Duration::ZERO` 表示禁用所有依赖双击的组件手势。桌面运行时应在建树后、
    /// 首次事件分发前调用；应用显式设置的控件级间隔仍优先于该值。
    pub fn set_double_click_window(&mut self, window: Duration) {
        self.double_click_window = window;
    }

    /// 当前平台双击判定间隔。
    pub fn double_click_window(&self) -> Duration {
        self.double_click_window
    }

    /// 替换应用级快捷键注册表。
    ///
    /// 键盘事件先交给当前焦点控件；控件返回 `Ignored` 后，树按注册顺序取
    /// **第一条**匹配的快捷键，把它的 [`crate::Command`] 放入待处理队列。
    /// 因此 `Ctrl+C` 等编辑手势不会被全局绑定抢走，应用动作也能在任意
    /// 焦点下生效。
    pub fn set_shortcuts(&mut self, shortcuts: Vec<crate::shortcut::Shortcut>) {
        self.shortcuts = shortcuts;
    }

    /// 追加一条快捷键；同一按键的多条绑定按注册顺序优先。
    pub fn add_shortcut(&mut self, shortcut: crate::shortcut::Shortcut) {
        self.shortcuts.push(shortcut);
    }

    /// 清空全部快捷键。
    pub fn clear_shortcuts(&mut self) {
        self.shortcuts.clear();
    }

    /// 当前快捷键注册表。
    pub fn shortcuts(&self) -> &[crate::shortcut::Shortcut] {
        &self.shortcuts
    }

    /// 列出注册表中争夺同一键位的绑定对。
    ///
    /// 只做只读检查，不改变派发顺序（仍按注册顺序取第一条匹配项）。
    /// 应用可在启动时调用并记录警告；Inspector 也会用它显示冲突数量。
    pub fn shortcut_conflicts(&self) -> Vec<crate::shortcut::ShortcutConflict> {
        let mut conflicts = Vec::new();
        for first in 0..self.shortcuts.len() {
            for second in (first + 1)..self.shortcuts.len() {
                let a = &self.shortcuts[first];
                let b = &self.shortcuts[second];
                if a.conflicts_with(b) {
                    conflicts.push(crate::shortcut::ShortcutConflict {
                        first,
                        second,
                        key: a.key(),
                        modifiers: a.modifiers(),
                    });
                }
            }
        }
        conflicts
    }

    /// 当前焦点控件未消费时，尝试把事件匹配成一条快捷键命令。
    fn dispatch_shortcut(
        &mut self,
        event: &UiEvent,
        trace: Option<&mut Option<ShortcutDispatch>>,
    ) -> bool {
        let Some((index, shortcut)) = self
            .shortcuts
            .iter()
            .enumerate()
            .find(|(_, shortcut)| shortcut.matches(event))
        else {
            let Some(trace) = trace else {
                return false;
            };
            if !matches!(event, UiEvent::KeyRepeat { .. }) {
                return false;
            }
            let Some((index, _)) = self
                .shortcuts
                .iter()
                .enumerate()
                .find(|(_, shortcut)| !shortcut.repeats() && shortcut.matches_trigger(event))
            else {
                return false;
            };
            *trace = Some(ShortcutDispatch {
                index,
                dispatched: false,
                suppressed_reason: Some(ShortcutSuppression::RepeatDisabled),
            });
            return false;
        };
        if let Some(trace) = trace {
            *trace = Some(ShortcutDispatch {
                index,
                dispatched: true,
                suppressed_reason: None,
            });
        }
        let command = shortcut.command().clone();
        self.pending
            .push(PendingCommand::untracked(command, self.command_generation));
        true
    }

    /// 当前鼠标悬停的节点 id（最近一次 `MouseMove` 命中且未被移除的结果）。
    ///
    /// 无副作用；返回 `None` 表示没有悬停节点（指针在窗口外或整棵树都不命中）。
    pub fn hovered(&self) -> Option<&str> {
        self.hovered.as_deref()
    }

    /// 当前索引里的节点数量。
    ///
    /// 只读、无副作用。给开发者调试面板 / 诊断工具做体量概览；语义树快照
    /// 会遍历并序列化每个节点，不适合高频轮询，这个计数只读索引长度。
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// 返回主树与所有浮层中重复出现的 Widget id。
    ///
    /// 顺序按首次发现去重，便于日志直接阅读。正常情况下应为空；
    /// `add_node` / `insert_node` / `open_popup` / `open_modal_popup` 会拒绝
    /// 会制造新冲突的子树。初始根树和 `root_mut()` 可以绕过这些入口，
    /// 因此开发者诊断面板可调用本方法检查现有冲突。
    pub fn duplicate_ids(&self) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        collect_duplicate_ids(self.root.as_ref(), &mut seen, &mut out);
        for popup in &self.popups {
            collect_duplicate_ids(popup.widget.as_ref(), &mut seen, &mut out);
        }
        out
    }

    /// 只检查一棵尚未挂载的控件子树的重复 id。
    ///
    /// 用途：`AppHost` 在 `replace_root` 之前预检新树，避免重复 id panic
    /// 时旧树已经被卸载。顺序按首次发现，结果稳定。
    pub fn duplicate_ids_in(root: &dyn Widget) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        collect_duplicate_ids(root, &mut seen, &mut out);
        out
    }

    /// 只读核对树内关键不变量，返回全部发现的违规描述。
    ///
    /// 检查范围：
    /// - 主树与浮层内 Widget id 全局唯一，且 `Popup::id` 与浮层根控件 id 一致；
    /// - 已建立布局索引时，`nodes` 的键/矩形与当前可见树一致，`paint_order` 的
    ///   父子下标、slot、矩形、clip 与可见前序一致，且节点索引与绘制条目使用同一墨迹边距；
    /// - `modal_root` 指向当前可见的最后一个 Modal；
    /// - `focus` / `focus_path` 能解析到真实且可见的焦点路径，`focus_order` 条目均为
    ///   当前作用域内可聚焦且未禁用的路径；
    /// - 每个指针至多一条捕获，捕获路径解析到当前 owner 中的目标且仍有效。
    ///
    /// 本方法不修改树，诊断用途需要 O(n) 遍历，不应在每帧热路径调用。正常操作应始终
    /// 返回 `Ok(())`；原始可变逃逸接口造成的重复 id、悬空焦点/捕获或陈旧索引会作为
    /// `Err` 返回，便于测试和调试面板定位问题。
    pub fn debug_verify_invariants(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();
        self.debug_verify_identity_invariants(&mut errors);
        self.debug_verify_index_invariants(&mut errors);
        self.debug_verify_focus_invariants(&mut errors, true);
        self.debug_verify_capture_invariants(&mut errors, true);
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    fn debug_verify_identity_invariants(&self, errors: &mut Vec<String>) {
        for id in self.duplicate_ids() {
            errors.push(format!("duplicate widget id `{id}`"));
        }
        for popup in &self.popups {
            if popup.id != popup.widget.id() {
                errors.push(format!(
                    "popup id `{}` does not match root widget id `{}`",
                    popup.id,
                    popup.widget.id()
                ));
            }
        }
    }

    fn debug_verify_index_invariants(&self, errors: &mut Vec<String>) {
        // 未布局或整棵树不可见时没有索引快照可核对；其余状态必须严格一致。
        if self.nodes.is_empty() && self.paint_order.is_empty() {
            return;
        }

        #[derive(Clone, Copy)]
        struct ExpectedPaint {
            parent: Option<usize>,
            slot: usize,
            rect: Rect,
            clip: Option<Rect>,
            render_clip: Option<Rect>,
            key: u64,
        }

        fn combine_clip(a: Option<Rect>, b: Option<Rect>) -> Option<Rect> {
            match (a, b) {
                (Some(a), Some(b)) => Some(a.intersect(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            }
        }

        fn collect_expected_nodes(
            node: &dyn Widget,
            expected: &mut HashMap<u64, (String, Rect)>,
            errors: &mut Vec<String>,
        ) {
            if !node_is_visible(node) {
                return;
            }
            let id = node.id();
            let key = crate::layout::id_key(id);
            if let Some(custom) = node.cache_key() {
                if custom != key {
                    errors.push(format!(
                        "widget `{id}` cache_key {custom:#x} does not match id key {key:#x}"
                    ));
                }
            }
            if let Some((other, _)) = expected.insert(key, (id.to_string(), node.rect())) {
                errors.push(format!(
                    "node index key collision at {key:#x} between widgets `{other}` and `{id}`"
                ));
            }
            for child in node.children() {
                collect_expected_nodes(child.as_ref(), expected, errors);
            }
        }

        let mut expected_nodes = HashMap::new();
        collect_expected_nodes(self.root.as_ref(), &mut expected_nodes, errors);
        for popup in &self.popups {
            if popup_is_visible(popup) {
                collect_expected_nodes(popup.widget.as_ref(), &mut expected_nodes, errors);
            }
        }

        if self.nodes.len() != expected_nodes.len() {
            errors.push(format!(
                "node index length mismatch: indexed {}, visible {}",
                self.nodes.len(),
                expected_nodes.len()
            ));
        }
        let mut missing = Vec::new();
        for (key, (id, rect)) in &expected_nodes {
            match self.nodes.get(key) {
                Some(data) => {
                    if data.rect != *rect {
                        errors.push(format!(
                            "node index rect mismatch for `{id}`: indexed {:?}, widget {:?}",
                            data.rect, rect
                        ));
                    }
                }
                None => missing.push(format!("`{id}` ({key:#x})")),
            }
        }
        missing.sort();
        for item in missing {
            errors.push(format!("node index missing visible widget {item}"));
        }
        let mut stale_keys: Vec<u64> = self
            .nodes
            .keys()
            .copied()
            .filter(|key| !expected_nodes.contains_key(key))
            .collect();
        stale_keys.sort_unstable();
        for key in stale_keys {
            errors.push(format!("node index contains stale key {key:#x}"));
        }

        fn collect_expected_paint(
            node: &dyn Widget,
            parent: Option<usize>,
            slot: usize,
            inherited_clip: Option<Rect>,
            path: &mut Vec<usize>,
            out: &mut Vec<ExpectedPaint>,
            modal_root: &mut Option<Vec<usize>>,
        ) {
            if !node_is_visible(node) {
                return;
            }
            let rect = node.rect();
            let clip = combine_clip(inherited_clip, node.clip());
            let me = out.len();
            if node.is_modal() {
                *modal_root = Some(path.clone());
            }
            out.push(ExpectedPaint {
                parent,
                slot,
                rect,
                clip,
                render_clip: inherited_clip,
                key: crate::layout::id_key(node.id()),
            });
            for (index, child) in node.children().iter().enumerate() {
                let child_rect = child.rect();
                let extra = node
                    .children_clip(child_rect)
                    .map(|clip| clip.intersect(rect));
                let child_inherited = combine_clip(clip, extra);
                path.push(index);
                collect_expected_paint(
                    child.as_ref(),
                    Some(me),
                    index,
                    child_inherited,
                    path,
                    out,
                    modal_root,
                );
                path.pop();
            }
        }

        let mut expected_paint = Vec::new();
        let mut expected_modal_root = None;
        let mut path = Vec::new();
        collect_expected_paint(
            self.root.as_ref(),
            None,
            0,
            None,
            &mut path,
            &mut expected_paint,
            &mut expected_modal_root,
        );

        if self.paint_order.len() != expected_paint.len() {
            errors.push(format!(
                "paint_order length mismatch: indexed {}, visible {}",
                self.paint_order.len(),
                expected_paint.len()
            ));
        }
        for (index, (actual, expected)) in self
            .paint_order
            .iter()
            .zip(expected_paint.iter())
            .enumerate()
        {
            if actual.parent != expected.parent
                || actual.slot != expected.slot
                || actual.rect != expected.rect
                || actual.clip != expected.clip
                || actual.render_clip != expected.render_clip
            {
                errors.push(format!(
                    "paint_order[{index}] diverged: indexed (parent={:?}, slot={}, rect={:?}, clip={:?}, render_clip={:?}), tree (parent={:?}, slot={}, rect={:?}, clip={:?}, render_clip={:?})",
                    actual.parent,
                    actual.slot,
                    actual.rect,
                    actual.clip,
                    actual.render_clip,
                    expected.parent,
                    expected.slot,
                    expected.rect,
                    expected.clip,
                    expected.render_clip,
                ));
                break;
            }
            if let Some(data) = self.nodes.get(&expected.key) {
                if data.ink != actual.ink {
                    errors.push(format!(
                        "paint_order[{index}] ink {} differs from node index ink {}",
                        actual.ink, data.ink
                    ));
                    break;
                }
            }
        }
        if self.modal_root != expected_modal_root {
            errors.push(format!(
                "modal_root {:?} does not match visible modal path {:?}",
                self.modal_root, expected_modal_root
            ));
        }
    }

    fn debug_verify_focus_invariants(&self, errors: &mut Vec<String>, check_state: bool) {
        let active_scope = self.active_focus_scope_path();
        if check_state {
            let mut seen_focus_paths = HashSet::new();
            for (index, focus_path) in self.focus_order.iter().enumerate() {
                if !seen_focus_paths.insert(focus_path.clone()) {
                    errors.push(format!(
                        "focus_order[{index}] duplicates path {focus_path:?}"
                    ));
                    continue;
                }
                if let Some(scope) = active_scope.as_deref() {
                    if !focus_path.starts_with(scope) {
                        errors.push(format!(
                            "focus_order[{index}] path {focus_path:?} escapes active scope {scope:?}"
                        ));
                    }
                }
                if !path_is_open_in(self.root.as_ref(), focus_path)
                    || path_has_disabled(self.root.as_ref(), focus_path)
                {
                    errors.push(format!(
                        "focus_order[{index}] path {focus_path:?} is not open and enabled"
                    ));
                    continue;
                }
                if node_at_path_in(self.root.as_ref(), focus_path)
                    .is_none_or(|node| !node.focusable())
                {
                    errors.push(format!(
                        "focus_order[{index}] path {focus_path:?} does not resolve to a focusable widget"
                    ));
                }
            }
        }

        let Some(focus) = self.focus.as_deref() else {
            if self.focus_path.is_some() {
                errors.push("focus_path is set while focus is None".to_string());
            }
            return;
        };

        if let Some(path) = find_path_in(self.root.as_ref(), focus) {
            if self.focus_path.as_deref() != Some(path.as_slice()) {
                errors.push(format!(
                    "focus_path {:?} does not match main-tree path {:?} for `{focus}`",
                    self.focus_path, path
                ));
            }
            if check_state {
                if let Some(scope) = active_scope.as_deref() {
                    if !path.starts_with(scope) {
                        errors.push(format!(
                            "focus target `{focus}` path {path:?} escapes active scope {scope:?}"
                        ));
                    }
                }
                if !path_is_open_in(self.root.as_ref(), &path) {
                    errors.push(format!(
                        "focus target `{focus}` resolves to a closed or hidden main-tree path"
                    ));
                }
                if path_has_disabled(self.root.as_ref(), &path) {
                    errors.push(format!("focus target `{focus}` has a disabled ancestor"));
                }
                if node_at_path_in(self.root.as_ref(), &path).is_none_or(|node| !node.focusable()) {
                    errors.push(format!(
                        "focus target `{focus}` is not focusable in the main tree"
                    ));
                }
            }
            return;
        }

        let mut resolved = false;
        for popup in self.popups.iter().rev() {
            if check_state && !popup_is_visible(popup) {
                continue;
            }
            let root = popup.widget.as_ref();
            let Some(path) = find_path_in(root, focus) else {
                continue;
            };
            resolved = true;
            if self.focus_path.is_some() {
                errors.push(format!("focus_path must be None for popup focus `{focus}`"));
            }
            if check_state {
                if !path_is_open_in(root, &path) {
                    errors.push(format!(
                        "focus target `{focus}` resolves to a closed or hidden popup path"
                    ));
                }
                if path_has_disabled(root, &path) {
                    errors.push(format!(
                        "popup focus target `{focus}` has a disabled ancestor"
                    ));
                }
                if node_at_path_in(root, &path).is_none_or(|node| !node.focusable()) {
                    errors.push(format!(
                        "focus target `{focus}` is not focusable in popup `{}`",
                        popup.id
                    ));
                }
            }
            break;
        }
        if !resolved {
            errors.push(format!(
                "focus target `{focus}` does not resolve to a main-tree or visible popup path"
            ));
        }
    }

    fn debug_verify_capture_invariants(&self, errors: &mut Vec<String>, check_state: bool) {
        let mut seen_pointers = HashSet::new();
        for cap in &self.captures {
            if !seen_pointers.insert(cap.pointer) {
                errors.push(format!(
                    "duplicate pointer capture entry for {:?}",
                    cap.pointer
                ));
            }
            let resolved = match &cap.owner {
                CaptureOwner::Main => {
                    let expected = find_path_in(self.root.as_ref(), &cap.target);
                    if expected.as_deref() != Some(cap.path.as_slice()) {
                        errors.push(format!(
                            "main-tree capture for `{}` has path {:?}, expected {:?}",
                            cap.target, cap.path, expected
                        ));
                        false
                    } else {
                        true
                    }
                }
                CaptureOwner::Popup(id) => {
                    let Some(popup) = self.popups.iter().find(|popup| popup.id == *id) else {
                        errors.push(format!(
                            "popup capture owner `{id}` for `{}` does not exist",
                            cap.target
                        ));
                        continue;
                    };
                    let expected = find_path_in(popup.widget.as_ref(), &cap.target);
                    if expected.as_deref() != Some(cap.path.as_slice()) {
                        errors.push(format!(
                            "popup `{id}` capture for `{}` has path {:?}, expected {:?}",
                            cap.target, cap.path, expected
                        ));
                        false
                    } else {
                        true
                    }
                }
            };
            if check_state && resolved && !self.capture_is_valid(cap) {
                errors.push(format!(
                    "pointer capture for `{}` is not valid in the current modal/popup/visibility state",
                    cap.target
                ));
            }
        }
    }

    #[cfg(debug_assertions)]
    fn debug_assert_invariants(&self, phase: &str) {
        if let Err(errors) = self.debug_verify_invariants() {
            panic!(
                "UiTree invariant violation during {phase}: {}",
                errors.join("; ")
            );
        }
    }

    #[cfg(debug_assertions)]
    fn debug_assert_dispatch_invariants(&self, phase: &str) {
        let mut errors = Vec::new();
        self.debug_verify_identity_invariants(&mut errors);
        // 结构性改动会请求 layout；在下一次 layout 完成前，索引、焦点路径与捕获
        // 路径允许等待统一重建，但重复 id/浮层 id 始终必须一致。
        if !self.layout_requested {
            self.debug_verify_index_invariants(&mut errors);
            // dispatch 会在入口处自行校正失效捕获；这里只核对焦点/捕获能否按 id
            // 解析，不要求目标此刻仍处于可用（可能刚被外部禁用）。
            self.debug_verify_focus_invariants(&mut errors, false);
            self.debug_verify_capture_invariants(&mut errors, false);
        }
        if !errors.is_empty() {
            panic!(
                "UiTree invariant violation during {phase}: {}",
                errors.join("; ")
            );
        }
    }

    /// 当前帧的脏区快照。
    ///
    /// 只读；`DirtyRegion::is_full()` 为真表示整窗都需要重绘。
    /// 脏区在 `render()` 结束后清空，所以渲染完成后再读一定是空的。
    pub fn dirty(&self) -> &DirtyRegion {
        &self.dirty
    }

    /// 把某个节点的矩形加入脏区（下一帧只重绘这块）。
    ///
    /// 输入：`id`。**必须已经布局过**（`rects` 里找不到就静默什么都不做）。
    /// 返回：无。
    /// 副作用：累加脏区；不影响布局。若该节点已关闭（不在索引里）同样无效——
    /// 关闭浮层的重绘应由 `EventResult::Relayout` 触发全窗重绘。
    pub fn invalidate(&mut self, id: &str) {
        if let Some(rect) = self.nodes.get(&crate::layout::id_key(id)).map(|d| d.rect) {
            self.add_dirty_rect_for(id, rect);
        }
    }

    /// Expand a logical dirty rect for text ink, then clip the result to the viewport.
    ///
    /// 这是**唯一**的外扩实现，所有入口共用：
    /// - `add_dirty_rect()`：树级默认边距（拿不到节点 id 的路径）；
    /// - `add_dirty_rect_for()`：按节点自己的边距（`Widget::ink_overflow`）。
    ///
    /// 两处各写一份会立刻分叉 —— 本轮修的就是"只有 16px 够用"。
    fn add_dirty_rect_with_margin(&mut self, rect: Rect, margin: f32) {
        if rect.is_empty() {
            return;
        }
        let margin = margin.max(0.0);
        let expanded = Rect::new(
            rect.x - margin,
            rect.y - margin,
            rect.w + 2.0 * margin,
            rect.h + 2.0 * margin,
        );
        let viewport = Rect::new(0.0, 0.0, self.viewport.w, self.viewport.h);
        self.dirty.add(expanded.intersect(viewport));
    }

    /// 用树级默认边距标脏（无节点上下文的路径）。
    fn add_dirty_rect(&mut self, rect: Rect) {
        let margin = self.ink_margin;
        self.add_dirty_rect_with_margin(rect, margin);
    }

    /// 用**该节点自己的**墨迹边距标脏；节点没有覆盖时退回树级默认。
    fn add_dirty_rect_for(&mut self, id: &str, rect: Rect) {
        self.add_dirty_rect_for_key(crate::layout::id_key(id), rect);
    }

    /// 同上，但直接收缓存键（省掉一次字符串哈希）。
    ///
    /// 布局前后对比 rect 的路径拿到的就是 u64 键（来自 `rects` 索引表），
    /// 若先转成字符串再哈希回来，等于每次布局都白做一遍节点数 × 一次 FNV。
    fn add_dirty_rect_for_key(&mut self, key: u64, rect: Rect) {
        let margin = self
            .nodes
            .get(&key)
            .map(|d| d.ink)
            .unwrap_or(self.ink_margin);
        self.add_dirty_rect_with_margin(rect, margin);
    }

    /// 整窗重绘：把脏区置为 `full`。
    ///
    /// 返回：无。副作用：下一帧会画所有 `needs_paint` 为真的节点。
    /// 用在哪：窗口尺寸变化、主题切换、关闭浮层（旧内容需要被覆盖）等
    /// "无法用矩形表达"的场景。不要每帧调用——它会让脏区剪枝完全失效。
    pub fn invalidate_all(&mut self) {
        self.dirty = DirtyRegion::full();
    }

    /// 发一条应用级 live announcement（供读屏器播报）。
    ///
    /// 输入：`text`（首尾空白会被去除；空文本直接忽略）、`priority`。
    /// 返回：本次公告的单调序号；连续重复的同优先级同文本返回上一次的序号
    /// （去重），空文本返回 `0`。
    ///
    /// 语义：公告会进入 [`Self::snapshot`] 根节点下的稳定 live 虚拟节点，
    /// AccessKit / ARIA 适配层无需轮询控件即可消费。最近 `MAX_ANNOUNCEMENTS`
    /// 条会保留在 [`Self::announcements`] 中供诊断与平台桥接查询。
    ///
    /// 副作用：请求一次整窗重绘，确保无障碍镜像在下一次帧边界拿到新公告。
    /// 公告不是高频路径；正常 UI 不应每帧调用。
    pub fn announce(&mut self, text: impl Into<String>, priority: AnnouncementPriority) -> u64 {
        let text = text.into().trim().to_string();
        if text.is_empty() {
            return 0;
        }
        if let Some(last) = self.announcements.last() {
            if last.priority == priority && last.text == text {
                return last.sequence;
            }
        }
        self.announcement_seq = self.announcement_seq.saturating_add(1);
        let sequence = self.announcement_seq;
        self.announcements.push(Announcement {
            sequence,
            text,
            priority,
        });
        if self.announcements.len() > MAX_ANNOUNCEMENTS {
            self.announcements.remove(0);
        }
        self.invalidate_all();
        sequence
    }

    /// 清空公告历史与 live 虚拟节点内容；返回是否确实清掉了内容。
    ///
    /// 公告序号不会回退：清空后新公告仍拿更大的 `sequence`，避免平台层
    /// 把"清空后重发"误判成旧公告。
    pub fn clear_announcements(&mut self) -> bool {
        if self.announcements.is_empty() {
            return false;
        }
        self.announcements.clear();
        self.invalidate_all();
        true
    }

    /// 最近公告窗口（按时间顺序，最新在末尾）。
    pub fn announcements(&self) -> &[Announcement] {
        &self.announcements
    }

    /// 某一优先级的最新公告。
    pub fn latest_announcement(&self, priority: AnnouncementPriority) -> Option<&Announcement> {
        self.announcements
            .iter()
            .rev()
            .find(|announcement| announcement.priority == priority)
    }

    /// 已分配的最大公告序号（`0` = 从未发过公告）。
    pub fn announcement_sequence(&self) -> u64 {
        self.announcement_seq
    }

    /// 浮层内部的可聚焦控件 id（前序，与树内 `rebuild_focus_order` 同一契约）。
    fn popup_focus_ids(popup: &Popup) -> Vec<String> {
        fn walk(node: &dyn Widget, out: &mut Vec<String>) {
            if !node_is_visible(node) || node.is_disabled() {
                return;
            }
            if node.focusable() {
                out.push(node.id().to_string());
            }
            for c in node.children() {
                walk(c.as_ref(), out);
            }
        }
        let mut out = Vec::new();
        walk(popup.widget.as_ref(), &mut out);
        out
    }

    /// 浮层内是否至少有一个打开且可聚焦的控件。
    fn popup_wants_focus(popup: &Popup) -> bool {
        fn walk(node: &dyn Widget) -> bool {
            if !node_is_visible(node) || node.is_disabled() {
                return false;
            }
            node.focusable() || node.children().iter().any(|child| walk(child.as_ref()))
        }
        walk(popup.widget.as_ref())
    }

    /// 浮层内某 id 当前是否可作为焦点目标。
    fn popup_target_is_focusable(popup: &Popup, id: &str) -> bool {
        let root = popup.widget.as_ref();
        let Some(path) = find_path_in(root, id) else {
            return false;
        };
        if !path_is_open_in(root, &path) {
            return false;
        }
        if path_has_disabled(root, &path) {
            return false;
        }
        node_at_path_in(root, &path).is_some_and(|node| node.focusable())
    }

    /// 主树或浮层里的 id 当前是否可作为焦点目标。
    fn target_is_focusable(&self, id: &str) -> bool {
        if let Some(path) = self.find_path(id) {
            return path_is_open_in(self.root.as_ref(), &path)
                && !path_has_disabled(self.root.as_ref(), &path)
                && self.node_at_ref(&path).is_some_and(|node| node.focusable());
        }
        self.popup_index_of(id)
            .is_some_and(|index| Self::popup_target_is_focusable(&self.popups[index], id))
    }

    /// 作用域子树里的可聚焦 id（前序；关闭子树和禁用节点跳过）。
    fn focusable_ids_in_scope(&self, scope: &[usize]) -> Vec<String> {
        self.node_at_ref(scope)
            .map(focusable_ids)
            .unwrap_or_default()
    }

    /// 不进入浮层栈的背景焦点候选；用于 `prev_focus` 失效后的安全重接。
    fn first_background_focus_target(&self) -> Option<String> {
        let scope = self.active_focus_scope_path().unwrap_or_default();
        self.focusable_ids_in_scope(&scope).into_iter().next()
    }

    /// 某个 id 是否属于浯层（返回浯层下标）。
    fn popup_index_of(&self, id: &str) -> Option<usize> {
        fn contains(node: &dyn Widget, id: &str) -> bool {
            if node.id() == id {
                return true;
            }
            node.children().iter().any(|c| contains(c.as_ref(), id))
        }
        self.popups
            .iter()
            .position(|p| contains(p.widget.as_ref(), id))
    }

    /// 当前最上层的**打开中**模态浮层下标（没有则 `None`）。
    ///
    /// 关闭中的浮层（`widget.is_open() == false`）仍在 `popups` 里等待
    /// 拆除，但它不能继续拦截输入或充当模态作用域。
    fn top_modal_popup_index(&self) -> Option<usize> {
        self.popups
            .iter()
            .rposition(|popup| popup.modal && popup_is_visible(popup))
    }

    /// 当前最上层的可见 popup：打开且已有非空矩形。
    ///
    /// 原生栈快照、native 布局选择和 popup 指针捕获必须共用这条“可见性”
    /// 定义，否则零矩形或隐藏层的存在会让不同消费者得出不同栈顶。
    fn topmost_visible_popup(&self) -> Option<&Popup> {
        self.popups
            .iter()
            .rev()
            .find(|popup| popup_is_visible(popup) && !popup.rect.is_empty())
    }

    /// 某个 id 是否属于**打开且可见**的浮层，并且它在浮层内也处于可见路径。
    ///
    /// `popup_index_of` 故意仍包含关闭中的浮层：关闭、焦点恢复和
    /// `prev_focus` 重接需要找到它们；隐藏浮层仍保持打开，但不参与输入路由。
    /// 输入路由必须使用本方法。
    fn open_popup_index_of(&self, id: &str) -> Option<usize> {
        self.popups.iter().position(|popup| {
            if !popup_is_visible(popup) {
                return false;
            }
            let root = popup.widget.as_ref();
            find_path_in(root, id).is_some_and(|path| path_is_open_in(root, &path))
        })
    }

    /// 解析一次捕获请求。主树优先，其次才是打开中的浮层。
    fn resolve_capture(
        &self,
        id: &str,
        pointer: PointerId,
        kind: PointerKind,
        button: Option<MouseButton>,
    ) -> Option<CaptureState> {
        if let Some(path) = self.find_path(id) {
            if path_is_open_in(self.root.as_ref(), &path) {
                return Some(CaptureState {
                    owner: CaptureOwner::Main,
                    target: id.to_string(),
                    path,
                    button,
                    pointer,
                    kind,
                });
            }
            return None;
        }

        let index = self.open_popup_index_of(id)?;
        let popup = &self.popups[index];
        let path = find_path_in(popup.widget.as_ref(), id)?;
        if !path_is_open_in(popup.widget.as_ref(), &path) {
            return None;
        }
        Some(CaptureState {
            owner: CaptureOwner::Popup(popup.id.clone()),
            target: id.to_string(),
            path,
            button,
            pointer,
            kind,
        })
    }

    /// 某个指针当前的捕获。
    fn capture_for(&self, pointer: PointerId) -> Option<&CaptureState> {
        self.captures.iter().find(|cap| cap.pointer == pointer)
    }

    /// 原生浮层栈等消费者只关心"当前主导指针"时的捕获视图。
    ///
    /// 鼠标优先；没有鼠标捕获时回退到第一条（最早建立的）指针捕获。
    fn primary_capture(&self) -> Option<&CaptureState> {
        self.capture_for(PointerId::MOUSE)
            .or_else(|| self.captures.first())
    }

    fn set_capture(&mut self, cap: CaptureState) {
        if let Some(slot) = self.captures.iter_mut().find(|c| c.pointer == cap.pointer) {
            *slot = cap;
        } else {
            self.captures.push(cap);
        }
    }

    /// 捕获是否仍有效。路径和 id 必须同时匹配，防止布局增删后指向邻居。
    fn capture_is_valid(&self, cap: &CaptureState) -> bool {
        match &cap.owner {
            CaptureOwner::Main => {
                if self.has_modal_popup() {
                    return false;
                }
                if let Some(scope) = self.modal_root.as_ref() {
                    if !cap.path.starts_with(scope) {
                        return false;
                    }
                }
                path_is_open_in(self.root.as_ref(), &cap.path)
                    && !path_has_disabled(self.root.as_ref(), &cap.path)
                    && node_at_path_in(self.root.as_ref(), &cap.path)
                        .is_some_and(|node| node.id() == cap.target)
            }
            CaptureOwner::Popup(id) => {
                let modal_index = self.top_modal_popup_index();
                if let Some(modal_index) = modal_index {
                    if self
                        .popups
                        .get(modal_index)
                        .is_none_or(|modal| modal.id.as_str() != id.as_str())
                    {
                        return false;
                    }
                }
                let Some(index) = self
                    .popups
                    .iter()
                    .position(|popup| popup.id == *id && popup_is_visible(popup))
                else {
                    return false;
                };
                if self.popups[index].rect.is_empty()
                    || (modal_index.is_none()
                        && self
                            .topmost_visible_popup()
                            .is_none_or(|top| top.id.as_str() != id.as_str()))
                {
                    return false;
                }
                let popup = &self.popups[index];
                path_is_open_in(popup.widget.as_ref(), &cap.path)
                    && !path_has_disabled(popup.widget.as_ref(), &cap.path)
                    && node_at_path_in(popup.widget.as_ref(), &cap.path)
                        .is_some_and(|node| node.id() == cap.target)
            }
        }
    }

    /// 清空某个指针的捕获，不通知控件。用于正常抬起/显式释放。
    fn clear_pointer_capture_for(&mut self, pointer: PointerId) {
        self.captures.retain(|cap| cap.pointer != pointer);
    }

    /// 对单个捕获调用仍存活目标的 `pointer_capture_lost`。
    fn notify_capture_lost_in(&mut self, cap: &CaptureState) {
        match &cap.owner {
            CaptureOwner::Main => {
                if let Some(path) = self.find_path(&cap.target) {
                    if let Some(node) = self.node_at_mut(&path) {
                        if node.id() == cap.target {
                            node.pointer_capture_lost();
                        }
                    }
                }
            }
            CaptureOwner::Popup(id) => {
                let Some(index) = self.popups.iter().position(|popup| popup.id == *id) else {
                    return;
                };
                if let Some(node) = find_in_mut(self.popups[index].widget.as_mut(), &cap.target) {
                    node.pointer_capture_lost();
                }
            }
        }
    }

    /// 清空全部捕获并通知仍存活的目标：窗口失活、卸载节点、非法捕获回收都走这里。
    fn clear_pointer_capture_lost(&mut self) {
        self.cancel_drag_if_any();
        self.pending_pointer_capture_loss = None;
        let captures = std::mem::take(&mut self.captures);
        for cap in &captures {
            self.notify_capture_lost_in(cap);
        }
    }

    /// 清空某个指针的捕获并通知其目标。
    fn clear_pointer_capture_lost_for(&mut self, pointer: PointerId) {
        if self
            .drag
            .as_ref()
            .is_some_and(|drag| drag.pointer == pointer)
        {
            self.cancel_drag_if_any();
        }
        self.pending_pointer_capture_loss = None;
        let Some(index) = self.captures.iter().position(|cap| cap.pointer == pointer) else {
            return;
        };
        let cap = self.captures.remove(index);
        self.notify_capture_lost_in(&cap);
    }

    /// 取消活动中的拖放会话：先通知当前目标 `DragLeave`，再通知源 `DragEnd`。
    ///
    /// 幂等：没有会话时什么都不做。会话状态先取出再派发，避免回调里再次触发
    /// 取消时重入。
    fn cancel_drag_if_any(&mut self) {
        let Some(session) = self.drag.take() else {
            return;
        };
        if let Some(target) = session.target.clone() {
            let event = UiEvent::DragLeave {
                payload: session.payload.clone(),
            };
            let _ = self.dispatch_to(&target, &event);
        }
        let event = UiEvent::DragEnd {
            payload: session.payload,
            dropped: false,
        };
        let _ = self.dispatch_to(&session.source, &event);
    }

    /// 当前是否有活动的控件间拖放会话（诊断/测试用）。
    pub fn drag_active(&self) -> bool {
        self.drag.is_some()
    }

    /// 清空 hover 并沿现有 MouseLeave 路径通知旧目标及祖先。
    fn clear_hover_with_leave(&mut self) {
        let Some(old_id) = self.hovered.take() else {
            return;
        };
        self.invalidate(&old_id);
        self.dispatch_hover_leave(&old_id);
    }

    /// 从旧 hover 目标向根逐层派发 MouseLeave；与 MouseMove 的切换路径共用。
    /// `k = 0` 是根节点，不能省略，否则"包装型控件自己就是根"时收不到 Leave。
    fn dispatch_hover_leave(&mut self, id: &str) {
        if let Some(path) = self.find_path(id) {
            for k in (0..=path.len()).rev() {
                let _ = self.dispatch_target_only(&path[..k], &UiEvent::MouseLeave);
            }
        }
    }

    /// 布局重建后重新解析捕获路径；目标消失则按 lost 清理。
    fn refresh_capture_after_layout(&mut self) {
        if self.captures.is_empty() {
            return;
        }
        let captures = std::mem::take(&mut self.captures);
        let mut kept = Vec::with_capacity(captures.len());
        for mut cap in captures {
            let path = match &cap.owner {
                CaptureOwner::Main => self.find_path(&cap.target),
                CaptureOwner::Popup(id) => self
                    .popups
                    .iter()
                    .find(|popup| popup.id == *id && popup_is_visible(popup))
                    .and_then(|popup| find_path_in(popup.widget.as_ref(), &cap.target)),
            };
            let Some(path) = path else {
                self.notify_capture_lost_in(&cap);
                continue;
            };
            cap.path = path;
            if self.capture_is_valid(&cap) {
                kept.push(cap);
            } else {
                self.notify_capture_lost_in(&cap);
            }
        }
        self.captures = kept;
    }

    /// 关闭浮层前通知其内部的所有捕获目标。必须在移除控件前调用。
    fn notify_popup_capture_lost(&mut self, popup_id: &str) {
        let mut lost = Vec::new();
        let mut kept = Vec::with_capacity(self.captures.len());
        for cap in self.captures.drain(..) {
            if matches!(&cap.owner, CaptureOwner::Popup(id) if id == popup_id) {
                lost.push(cap);
            } else {
                kept.push(cap);
            }
        }
        self.captures = kept;
        if lost.is_empty() {
            return;
        };
        let Some(index) = self.popups.iter().position(|popup| popup.id == popup_id) else {
            return;
        };
        for cap in &lost {
            if let Some(node) = find_in_mut(self.popups[index].widget.as_mut(), &cap.target) {
                node.pointer_capture_lost();
            }
        }
    }

    /// 关闭操作收尾：模态切换或捕获目标失效时，最后再清一次。
    fn sanitize_capture_after_close(&mut self, closed_id: &str, was_modal: bool) {
        if self.captures.is_empty() {
            return;
        }
        let captures = std::mem::take(&mut self.captures);
        let mut kept = Vec::with_capacity(captures.len());
        for cap in captures {
            let invalid = match &cap.owner {
                CaptureOwner::Popup(id) => id == closed_id || !self.capture_is_valid(&cap),
                CaptureOwner::Main => was_modal || !self.capture_is_valid(&cap),
            };
            if invalid {
                self.notify_capture_lost_in(&cap);
            } else {
                kept.push(cap);
            }
        }
        self.captures = kept;
    }

    /// 输入入口的兜底：`is_open=false` 的浮层按正常关闭路径拆除。
    fn sweep_closed_popups(&mut self) {
        let ids: Vec<String> = self
            .popups
            .iter()
            .filter(|popup| !popup.widget.is_open())
            .map(|popup| popup.id.clone())
            .collect();
        for id in ids {
            self.close_popup(&id);
        }
    }

    /// 当前最上层的模态浯层（没有则 `None`）。
    ///
    /// 用途：调用方判断"现在是否处于模态态"（例如决定是否屏蔽快捷键）。
    pub fn modal_popup(&self) -> Option<&Popup> {
        self.top_modal_popup_index()
            .and_then(|index| self.popups.get(index))
    }

    /// 在模态浯层内循环焦点（Tab / Shift+Tab）。
    ///
    /// 返回：`true` = 已在浯层内移动焦点（上层应吃掉这次 Tab）。
    pub fn focus_next_in_modal(&mut self, delta: i32) -> bool {
        let Some(index) = self.top_modal_popup_index() else {
            return false;
        };
        let ids = Self::popup_focus_ids(&self.popups[index]);
        if ids.is_empty() {
            return false;
        }
        let cur = self
            .focus
            .as_deref()
            .and_then(|f| ids.iter().position(|i| i == f));
        let len = ids.len() as i32;
        let next = match cur {
            Some(i) => (i as i32 + delta).rem_euclid(len),
            None => {
                if delta >= 0 {
                    0
                } else {
                    len - 1
                }
            }
        } as usize;
        let target = ids[next].clone();
        self.set_focus_with_source(Some(target), FocusSource::Keyboard)
            .is_ok()
    }

    /// 在非模态（或当前顶层）浮层内移动焦点，绝不落到主树。
    fn focus_next_in_popup(&mut self, index: usize, delta: i32) -> bool {
        let Some(popup) = self.popups.get(index) else {
            return false;
        };
        let ids = Self::popup_focus_ids(popup);
        let cur = self
            .focus
            .as_deref()
            .and_then(|focus| ids.iter().position(|id| id == focus));
        let Some(next) = Self::stepped_index(ids.len(), cur, delta, self.tab_wrap) else {
            return false;
        };
        let target = ids[next].clone();
        self.set_focus_with_source(Some(target), FocusSource::Keyboard)
            .is_ok()
    }

    /// 创建一个绑定到 `owner` 的状态：**改值就自动标脏那个控件**。
    ///
    /// 输入：`owner`（控件 id）、`initial`（初值）。
    /// 返回：[`State<T>`](crate::state::State)（拿着它的人负责读/写）。
    /// 副作用：向树的失效队列注册订阅（`owner` 变更→ 下一帧标脏）。
    ///
    /// 与 `EventCtx::request_redraw()` 的分工：事件里用 `ctx`；
    /// 非事件途径（后台循环/定时器/回调）用 `State`。
    /// 拿一份失效队列句柄（给 `State::also_invalidate` 用）。
    ///
    /// 轻量 `Clone` 句柄（底层 `Arc<Mutex<..>>`），不持有树。
    pub fn invalidation_queue_clone(&self) -> crate::signal::Invalidation {
        self.invalidation_queue.clone()
    }

    /// 声明一段随树存活的状态，返回可读写的句柄。为什么不用 `Rc<RefCell>`：句柄变更会登记到树，树据此标脏；手写 `Rc` 就绕过了这套通知。
    pub fn use_state<T: Clone + PartialEq + 'static>(
        &mut self,
        owner: impl Into<String>,
        initial: T,
    ) -> crate::state::State<T> {
        crate::state::State::new(owner, initial, self.invalidation_queue.clone())
    }

    /// 把一个控件挂到 Overlay 层（屏幕最上层，不受父级裁切）。
    ///
    /// 输入：`widget`（id 必须树内唯一）、`anchor`（触发控件的屏幕矩形，
    /// 用于摆放：下方放不下会向上翻转）。
    /// 返回：`false` = 同 id 的浮层已存在（本次忽略）。
    /// 副作用：立刻重新布局（下一次 `layout` 会把它摆好）并标脏。
    pub fn open_popup(&mut self, widget: Box<dyn Widget>, anchor: Rect) -> bool {
        // 注意："打开弹层 ⇒ 整窗重绘"的契约在 **`push_popup` 里统一保证**
        // （它设 `dirty = DirtyRegion::full()`），而不是在这两个入口各自加一行。
        // 这样 `open_popup` 与 `open_modal_popup` 行为一致，也不依赖调用方顺序。
        self.push_popup(widget, anchor, false, None)
    }

    /// 打开一个**模态**浮层：底层不接收事件，直到它被关闭。
    pub fn open_modal_popup(&mut self, widget: Box<dyn Widget>, anchor: Rect) -> bool {
        self.push_popup(widget, anchor, true, None)
    }

    /// 打开一个锚点跟随指定 owner 控件移动的浮层。
    ///
    /// `owner` 是主树或更早打开浮层内控件的稳定 id。之后每次布局都会重新读取
    /// owner 的矩形并移动浮层；owner 暂时隐藏、被移除或落在后续浮层里时保留
    /// 上一次锚点。旧 [`UiTree::open_popup`] 保持一次性静态锚点语义不变。
    pub fn open_popup_following(
        &mut self,
        widget: Box<dyn Widget>,
        owner: impl Into<String>,
        anchor: Rect,
    ) -> bool {
        self.push_popup(widget, anchor, false, Some(owner.into()))
    }

    /// 打开一个锚点跟随指定 owner 控件移动的**模态**浮层。
    pub fn open_modal_popup_following(
        &mut self,
        widget: Box<dyn Widget>,
        owner: impl Into<String>,
        anchor: Rect,
    ) -> bool {
        self.push_popup(widget, anchor, true, Some(owner.into()))
    }

    fn push_popup(
        &mut self,
        mut widget: Box<dyn Widget>,
        anchor: Rect,
        modal: bool,
        anchor_owner: Option<String>,
    ) -> bool {
        let id = widget.id().to_string();
        if self.popups.iter().any(|p| p.id == id) {
            return false;
        }
        if self.subtree_has_id_conflict(widget.as_ref()) {
            eprintln!("[y901] open_popup: duplicate id `{id}` rejected");
            return false;
        }
        let anchor_owner = anchor_owner.filter(|owner| !owner.is_empty());
        let anchor_binding = anchor_owner.map(|owner| {
            let owner_rect = self
                .resolve_popup_anchor_owner(&owner, self.popups.len())
                .unwrap_or(Rect::ZERO);
            PopupAnchorBinding::new(owner, owner_rect, anchor)
        });
        let invalidation = self.invalidation_queue.clone();
        mount_recursive(widget.as_mut(), &invalidation);
        // 浮层不在主树里，但同样需要 generation 与首帧语义基线；否则首次
        // 语义变化只会被 refresh_semantics 当作“新实例”记账而不会推进 revision。
        let generation = self.next_generation;
        self.next_generation += 1;
        for id in collect_ids(widget.as_ref()) {
            self.generations.insert(id.clone(), generation);
            self.pending_semantic.insert(id);
        }
        // 新浮层会改变指针的直接命中层；旧捕获不能继续越过它。
        self.clear_pointer_capture_lost();
        // 记下弹出前的焦点：关闭时要还回去（否则键盘用户会"丢失焦点"）。
        let prev_focus = self.focus.clone();
        self.popups.push(Popup {
            id,
            widget,
            anchor,
            anchor_binding,
            rect: Rect::ZERO,
            modal,
            native: false,
            prev_focus,
        });
        self.layout_requested = true;
        // **弹层打开的契约**：必须整窗重绘。
        //
        // 局部重绘模式下每次绘制都被剪到脏区，而弹层（及模态遮罩）
        // 覆盖的区域亍往不在任何已标脏矩形内 → 不整窗重绘就会只画出一部分。
        // 放在这里而不是各入口，是为了让 `open_popup` / `open_modal_popup` 自动兼容。
        self.dirty = DirtyRegion::full();
        // 弹出层开启动画：150ms 缓动。
        // key 取该浮层的 id，于是"同一浮层重开"会打断上一次动画而不是叠加。
        // node 传 None：浮层不在普通节点索引里，靠整窗脏区重绘。
        let key =
            crate::animation::key_of(&self.popups.last().map(|p| p.id.clone()).unwrap_or_default());
        self.animate(
            key,
            crate::animation::Animate::new(
                0.0,
                1.0,
                std::time::Duration::from_millis(crate::animation::POPUP_OPEN_MS),
                crate::animation::Easing::EaseOutCubic,
            ),
            None,
        );
        // **浮层打开后把焦点交给它内部第一个可聚焦控件**。
        //
        // 否则键盘用户打开菜单/下拉框后，焦点仍停在下层触发控件：
        // `UiTree` 的键盘路由只认焦点节点，浮层里的 ↑↓/Enter 永远收不到。
        // Tooltip 等没有可聚焦内容的浮层不受影响（列表为空时保持原焦点）。
        let focus_target = self
            .popups
            .last()
            .and_then(|popup| Self::popup_focus_ids(popup).into_iter().next());
        if let Some(id) = focus_target {
            let _ = self.set_focus(Some(id));
        }
        true
    }

    /// 解析动态锚点 owner 的当前可见矩形。
    ///
    /// 先查主树，再按从顶向底的顺序查 `below_index` 之前的浮层。只接受打开且
    /// 可见、路径上所有祖先可见、且矩形非空有限的控件；否则返回 `None`，调用方
    /// 保留上一次锚点。
    fn resolve_popup_anchor_owner(&self, owner: &str, below_index: usize) -> Option<Rect> {
        resolve_visible_widget_rect(self.root.as_ref(), owner).or_else(|| {
            self.popups[..below_index.min(self.popups.len())]
                .iter()
                .rev()
                .find_map(|popup| {
                    if !popup_is_visible(popup) || popup.rect.is_empty() {
                        return None;
                    }
                    resolve_visible_widget_rect(popup.widget.as_ref(), owner)
                })
        })
    }

    /// 取树内或浮层节点的可变引用（按具体类型）。
    ///
    /// 主树找不到时会继续搜索浮层，顺序与 [`UiTree::node_semantics`] 一致；
    /// 用于测试、诊断与需要按类型更新浮层内控件的控制器。类型不对返回 `None`。
    ///
    /// 注意：这是原始可变逃逸，返回引用期间及归还之后都**不会**自动标脏、请求布局
    /// 或重建索引；增删/替换子节点或改变 id 会绕过挂载/卸载与 generation 管理。
    /// 仅视觉/语义状态且不改几何时优先用 [`UiTree::with_node_state_mut`] /
    /// [`UiTree::with_popup_state_mut`]（不请求重排、局部标脏并刷新语义）；
    /// 几何或结构可能变化的修改使用 [`UiTree::with_node_mut`]（回调后自动使
    /// 布局缓存失效、请求重排并整窗标脏）；确实需要手动事务时，几何可能变化请调用
    /// [`UiTree::mark_layout_dirty`] + [`UiTree::request_layout`] 并标脏，结构性变更
    /// 只能走 [`UiTree::add_node`] / [`UiTree::insert_node`] /
    /// [`UiTree::remove_node`] / [`UiTree::replace_root`]。
    pub fn node_as_mut<T: 'static>(&mut self, id: &str) -> Option<&mut T> {
        if let Some(path) = self.find_path(id) {
            let node = self.node_at_mut(&path)?;
            return node.as_any_mut()?.downcast_mut::<T>();
        }
        for popup in self.popups.iter_mut().rev() {
            if let Some(node) = find_in_mut(popup.widget.as_mut(), id) {
                return node.as_any_mut()?.downcast_mut::<T>();
            }
        }
        None
    }

    /// 取浮层里控件的可变引用（按具体类型）。
    ///
    /// 返回：`None` = 浮层不存在、或类型不对（**不 panic**）。
    /// 用途：浮层不在主树上，测试与诊断需要拿到它才能驱动。
    ///
    /// **逃逸警告**：与 [`UiTree::node_as_mut`] 相同，不自动失效缓存或索引；优先使用
    /// [`UiTree::with_popup_mut`]，结构性修改不要通过该引用进行。
    pub fn popup_as_mut<T: 'static>(&mut self, id: &str) -> Option<&mut T> {
        let popup = self.popups.iter_mut().find(|p| p.id() == id)?;
        popup.widget.as_any_mut()?.downcast_mut::<T>()
    }

    /// 关闭指定浮层；不存在返回 `false`（不 panic）。控件应通过 `EventCtx::request_close_popup` 调用，让关闭发生在分发结束后。
    pub fn close_popup(&mut self, id: &str) -> bool {
        if self.in_focus_change {
            if !self.popups.iter().any(|popup| popup.id() == id) {
                return false;
            }
            self.deferred_popup_closes.push(DeferredPopupClose {
                id: id.to_string(),
                // 旧焦点已经在当前焦点事务里收到过 Focus(false)。若事务被
                // veto、焦点没有换掉，延迟关闭不能再重复派发一次失焦。
                already_blurred: self.focus.clone(),
            });
            return true;
        }
        self.close_popup_now(id, None)
    }

    fn close_popup_now(&mut self, id: &str, already_blurred: Option<&str>) -> bool {
        let Some(pos) = self.popups.iter().position(|p| p.id() == id) else {
            return false;
        };
        // 可见层集合和 modal 状态变化会重新决定唯一的 native 槽位。
        // 关闭后必须重排，否则从“整栈 Overlay”切回“顶层 native”要等
        // 下一次无关布局才发生。
        self.layout_requested = true;
        // 浮层节点也进入主树的 `nodes` 索引（见 `layout` 末尾的 `walk_rects`），
        // 因此关闭后必须击穿根 fast path，让下一次 `layout` 重建索引并移除
        // 已卸载浮层的残留条目；仅置 `layout_requested` 不足以阻止布局缓存跳过。
        self.cache.mark_dirty(self.root.id());
        let rect = self.popups[pos].rect;
        let popup_ink = indexed_subtree_ink_margin(self.popups[pos].widget.as_ref(), &self.nodes);
        let was_modal = self.popups[pos].modal;
        let prev = self.popups[pos].prev_focus.clone();
        let had_focus = self.blur_focused_popup(pos, already_blurred);

        // 失焦通知可能再次提交候选点；它们仍指向即将拆除的层，必须丢弃。
        self.clear_pending_ime_for_popup(id);
        // 失焦处理器可能再次请求捕获；在控件被移除前通知并收回该浮层捕获。
        self.notify_popup_capture_lost(id);

        // 其他浮层的 `prev_focus` 可能指向这个浮层里的控件。先保留
        // 被删浮层，才能判断哪些引用需要重接；否则之后关闭上层浮层时
        // 会恢复到一个已经不存在的 id，焦点永久丢失。
        let removed = self.popups.remove(pos);
        // `prev_focus` 也可能直接指向浮层根 id（根控件可聚焦时），不只
        // 是它的后代；两种引用都必须视为“指向被删浮层”。
        let fallback = prev
            .clone()
            .filter(|target| !popup_contains_target(&removed, target))
            .filter(|target| self.target_is_focusable(target));
        let needs_rebase = self.popups.iter().any(|popup| {
            popup
                .prev_focus
                .as_deref()
                .is_some_and(|target| popup_contains_target(&removed, target))
        });
        let fallback = if fallback.is_none() && needs_rebase {
            self.first_background_focus_target()
        } else {
            fallback
        };
        for popup in &mut self.popups {
            let points_into_removed = popup
                .prev_focus
                .as_deref()
                .is_some_and(|target| popup_contains_target(&removed, target));
            if points_into_removed {
                popup.prev_focus = fallback.clone();
            }
        }

        let removed_widget = removed.widget;
        forget_recursive(removed_widget.as_ref(), self);
        let mut releases = Vec::new();
        unmount_recursive(removed_widget, &mut releases);
        self.pending_texture_releases.extend(releases);
        self.notify_observers_popup_closed(id);

        if had_focus {
            self.restore_focus(prev);
        }
        // close→capture 顺序：blur/restore 里的 follow-up 可能重新安装捕获，
        // 必须在所有关闭副作用结束后再清理一次，避免留下悬空状态。
        self.sanitize_capture_after_close(id, was_modal);
        // **模态遮罩盖的是整个视口**（绘制时 `fill_rect(viewport, 55% 黑)`），
        // 只重绘浮层自身矩形会让遮罩残留在屏幕上，直到某次偶然的整窗刷新。
        if was_modal {
            self.invalidate_all();
        } else if !rect.is_empty() {
            match popup_ink {
                Some(margin) => self.add_dirty_rect_with_margin(rect, margin),
                None => self.add_dirty_rect(rect),
            }
        }
        true
    }

    /// 执行焦点事务中暂存的浮层关闭/打开请求。
    ///
    /// 焦点事件里的 `request_close_popup` / `request_popup` 不能在
    /// `apply_focus_change` 提交焦点之前拆/建浮层，否则可能把即将提交的控件
    /// 从树里移除。这里在焦点提交后统一执行，并把嵌套事务产生的请求留到下一轮。
    fn flush_deferred_popup_ops(&mut self) {
        if self.in_focus_change || self.flushing_popup_ops {
            return;
        }

        self.flushing_popup_ops = true;
        loop {
            let closes = std::mem::take(&mut self.deferred_popup_closes);
            let requests = std::mem::take(&mut self.deferred_popup_requests);
            if closes.is_empty() && requests.is_empty() {
                break;
            }

            for pending in closes {
                self.close_popup_now(&pending.id, pending.already_blurred.as_deref());
            }
            for request in requests {
                let widget = (request.request.factory)();
                self.push_popup(
                    widget,
                    request.request.anchor,
                    request.request.modal,
                    request.anchor_owner,
                );
            }
        }
        self.flushing_popup_ops = false;
    }

    /// 关闭全部浮层，返回关了几个。
    pub fn close_all_popups(&mut self) -> usize {
        let n = self.popups.len();
        if n == 0 {
            // 没有浮层时必须是纯 no-op：不能因为调用者“顺手关一下”就清掉
            // 主树里正在进行的指针捕获或焦点。
            return 0;
        }
        self.layout_requested = true;
        // 最早弹出的那个记录了"弹出前的焦点"，它才是要还回去的目标。
        let restore = self.popups.first().and_then(|p| p.prev_focus.clone());
        let focused_popup = self.focus.as_deref().and_then(|focus| {
            self.popups
                .iter()
                .position(|p| find_in(p.widget.as_ref(), focus).is_some())
        });
        let had_focus = focused_popup
            .map(|index| self.blur_focused_popup(index, None))
            .unwrap_or(false);
        // 所有浮层都将被移除；先通知捕获目标（此控件仍存活）。
        self.clear_pointer_capture_lost();
        if matches!(
            self.pending_ime_owner.as_ref(),
            Some(PopupFocusOwner::Popup(_))
        ) {
            self.clear_pending_ime();
        }
        let removed_ids: Vec<String> = self.popups.iter().map(|popup| popup.id.clone()).collect();
        // 先收集再看（`drain` 持有 `self.popups` 的可变借用，期间不能调 `&mut self` 的方法）
        let mut was_modal = false;
        let removed: Vec<Popup> = self.popups.drain(..).collect();
        let popped: Vec<(Rect, Option<f32>)> = removed
            .iter()
            .map(|p| {
                was_modal |= p.modal;
                (
                    p.rect,
                    indexed_subtree_ink_margin(p.widget.as_ref(), &self.nodes),
                )
            })
            .collect();
        for popup in removed {
            let widget = popup.widget;
            forget_recursive(widget.as_ref(), self);
            let mut releases = Vec::new();
            unmount_recursive(widget, &mut releases);
            self.pending_texture_releases.extend(releases);
        }
        for id in &removed_ids {
            self.notify_observers_popup_closed(id);
        }
        // 同 `close_popup`：关掉过模态浮层就必须整窗重绘（遮罩覆盖视口）。
        if was_modal {
            self.invalidate_all();
        } else {
            for (rect, ink) in popped {
                if rect.is_empty() {
                    continue;
                }
                match ink {
                    Some(margin) => self.add_dirty_rect_with_margin(rect, margin),
                    None => self.add_dirty_rect(rect),
                }
            }
        }
        if had_focus {
            self.restore_focus(restore);
        }
        // restore_focus 也可能派发 Focus 并请求新的捕获；关闭全部浮层后
        // 这是新手势边界，不允许旧/新捕获继续存在。
        self.clear_pointer_capture_lost();
        n
    }

    fn notify_observers_popup_closed(&mut self, popup_id: &str) {
        notify_popup_closed_recursive(self.root.as_mut(), popup_id);
        for popup in &mut self.popups {
            notify_popup_closed_recursive(popup.widget.as_mut(), popup_id);
        }
    }

    /// 关闭所有由平台原生表面托管的浮层，返回关了几个。
    ///
    /// 主窗口失去激活时使用：只关闭已经离开主窗口、由独立表面承载的浮层，
    /// 不误关仍绘制在窗口内的普通 Overlay 或模态对话框。
    pub fn close_native_popups(&mut self) -> usize {
        let ids: Vec<String> = self
            .popups
            .iter()
            .filter(|p| p.native)
            .map(|p| p.id.clone())
            .collect();
        let mut closed = 0;
        for id in ids {
            if self.close_popup(&id) {
                closed += 1;
            }
        }
        if self.captures.iter().any(|cap| !self.capture_is_valid(cap)) {
            self.clear_pointer_capture_lost();
        }
        if closed > 0 {
            // 原生弹层的矩形通常有一部分在客户区外；整窗标脏既能清掉主窗口
            // 可能残留的旧 Overlay，也能保证下一次 render 进入同步/销毁表面路径。
            self.invalidate_all();
        }
        closed
    }

    /// 关闭浮层后把焦点还给弹出前的控件；不可用时尝试同一作用域内的下一个候选。
    fn restore_focus(&mut self, prev: Option<String>) {
        // 残留的模态浮层优先级最高：背景焦点绝不能越过它。
        if let Some(index) = self
            .popups
            .iter()
            .rposition(|p| p.modal && popup_is_visible(p))
        {
            let mut candidates = Vec::new();
            if let Some(id) = prev.as_deref() {
                if Self::popup_target_is_focusable(&self.popups[index], id) {
                    candidates.push(id.to_string());
                }
            }
            for id in Self::popup_focus_ids(&self.popups[index]) {
                if !candidates.iter().any(|candidate| candidate == &id) {
                    candidates.push(id);
                }
            }
            for target in candidates {
                if self.set_focus(Some(target)).is_ok() {
                    return;
                }
            }
            self.focus = None;
            self.focus_path = None;
            return;
        }

        // 主树里的模态子树与显式焦点作用域同样限制背景焦点恢复。
        if let Some(scope) = self.active_focus_scope_path() {
            let mut candidates = Vec::new();
            if let Some(id) = prev.as_deref() {
                if let Some(path) = self.find_path(id) {
                    if path.starts_with(&scope)
                        && path_is_open_in(self.root.as_ref(), &path)
                        && !path_has_disabled(self.root.as_ref(), &path)
                        && self.node_at_ref(&path).is_some_and(|node| node.focusable())
                    {
                        candidates.push(id.to_string());
                    }
                }
            }
            for id in self.focusable_ids_in_scope(&scope) {
                if !candidates.iter().any(|candidate| candidate == &id) {
                    candidates.push(id);
                }
            }
            for target in candidates {
                if self.set_focus(Some(target)).is_ok() {
                    return;
                }
            }
            self.focus = None;
            self.focus_path = None;
            return;
        }

        if let Some(id) = prev {
            if self.focus.as_deref() == Some(id.as_str()) && self.target_is_focusable(&id) {
                return;
            }
            if self.target_is_focusable(&id) && self.set_focus(Some(id.clone())).is_ok() {
                return;
            }
            // 上一目标不可用或 veto 时，在同一浮层、然后主树里继续尝试下一个。
            let mut candidates = Vec::new();
            if let Some(index) = self.popup_index_of(&id) {
                candidates.extend(Self::popup_focus_ids(&self.popups[index]));
            }
            for candidate in self.focusable_ids_in_scope(&[]) {
                if !candidates.iter().any(|existing| existing == &candidate) {
                    candidates.push(candidate);
                }
            }
            for candidate in candidates {
                if candidate == id {
                    continue;
                }
                if self.set_focus(Some(candidate)).is_ok() {
                    return;
                }
            }
            if self.focus.is_some() {
                return;
            }
        }

        // 没有可恢复目标时，别把焦点永久留在已经卸载的浮层节点上。
        // ContextMenu 是典型路径：打开前没有框架焦点，关闭后 `prev_focus` 为 None，
        // 旧实现直接返回，`tree.focus()` 会一直报一个已经不存在的菜单 id。
        if let Some(current) = self.focus.clone() {
            if self.find_path(&current).is_none() && self.popup_index_of(&current).is_none() {
                let _ = self.set_focus(None);
            }
        }
    }

    /// 关闭浮层前，把失焦通知发给该浮层内当前的焦点控件。
    ///
    /// 返回 `true` 表示焦点原本就在这个浮层里，并且已经被清空，调用方应在删除
    /// 浮层后恢复背景焦点。`veto_focus` 只影响事件返回值，不能阻止关闭。
    fn blur_focused_popup(&mut self, index: usize, already_blurred: Option<&str>) -> bool {
        let Some(focus) = self.focus.clone() else {
            return false;
        };
        let focused_inside = self
            .popups
            .get(index)
            .is_some_and(|popup| find_in(popup.widget.as_ref(), &focus).is_some());
        if !focused_inside {
            return false;
        }

        // 关闭是最终状态：失焦只为通知控件，不让它通过 veto 或后续请求
        // 反向修改正在拆除的树。状态类副作用（命令、重绘、IME、捕获）仍由
        // `finish_dispatch_with(..., false)` 保留。
        if already_blurred != Some(focus.as_str()) {
            let _ = self.send_focus_without_followups(&focus, false);
        }
        self.focus = None;
        self.focus_path = None;
        true
    }

    /// 是否有浮层打开。
    pub fn has_popup(&self) -> bool {
        !self.popups.is_empty()
    }

    /// 浮层列表（按开启顺序）。
    pub fn popups(&self) -> &[Popup] {
        &self.popups
    }

    /// 某个浮层的屏幕矩形（布局后有效）。
    pub fn popup_rect(&self, id: &str) -> Option<Rect> {
        self.popups.iter().find(|p| p.id() == id).map(|p| p.rect)
    }

    /// 设置浮层宿主策略。
    ///
    /// 切换到原生表面时必须重新布局并整窗重绘：浮层的命中矩形会从
    /// “夹在视口内”变成“可以超出窗口”。
    pub fn set_popup_hosting(&mut self, hosting: PopupHosting) {
        if self.popup_hosting == hosting {
            return;
        }
        self.popup_hosting = hosting;
        self.layout_requested = true;
        self.dirty = DirtyRegion::full();
    }

    /// 当前浮层宿主策略。
    pub fn popup_hosting(&self) -> PopupHosting {
        self.popup_hosting
    }

    /// 当前最上层、由布局选中使用平台原生表面的浮层；没有则返回 `None`。
    ///
    /// 这是单表面时代的兼容入口：返回当前 native 连续后缀中最上层的浮层。
    /// 多表面后端必须读取 [`UiTree::native_popup_stack`]。
    pub fn native_popup_surface(&self) -> Option<NativePopupSurface> {
        self.popups
            .iter()
            .rev()
            .find(|p| p.native && popup_is_visible(p) && !p.rect.is_empty())
            .map(|p| NativePopupSurface {
                id: p.id.clone(),
                rect: p.rect,
            })
    }

    /// 返回当前可见浮层诊断栈的稳定快照；没有可见浮层时返回 `None`。
    ///
    /// # 快照范围
    ///
    /// 仅当 [`PopupHosting::NativeWhenClipped`] 生效时返回内容。`layers` 按
    /// `UiTree.popups` 的开启顺序从底到顶排列，包含所有打开且已有非空矩形的
    /// 可见浮层。每层带布局确定的 [`NativePopupLayer::native`] 标志；
    /// 平台只能托管该标志为 `true` 的连续后缀，其余层留在主窗口 Overlay。
    ///
    /// [`NativePopupStack::focus_owner`] 反映实际焦点控件所属的 owner，允许
    /// 低于栈顶（例如上层 Tooltip 无可聚焦内容）。平台不得把栈顶当作键盘/
    /// IME 所有者的隐含规则。
    ///
    /// # generation
    ///
    /// `generation` 绑定快照内容而不是查询次数。本方法需要 `&mut self` 仅为了
    /// 记录差分；在快照内容未变化时连续调用返回相同代号。可见层集合、顺序、
    /// id、矩形、锚点、native 标志、模态/焦点意图、焦点/指针/IME 所有权、
    /// IME 候选点几何或失效捕获 epoch 变化时会递增一代。
    ///
    /// # 指针捕获 Lost
    ///
    /// 本方法**不会**因为快照里出现 [`PopupPointerOwner::Lost`] 就清掉树内
    /// capture。`Lost` 会保持稳定，直到平台用
    /// [`UiTree::acknowledge_pointer_capture_lost`] 确认已处理同一次失效事件。
    /// 这样 debug、宿主事件或 render 在真正帧边界之前做额外查询时，不会提前
    /// 消费 Lost，避免平台抓取残留。
    ///
    /// # 失败闭合
    ///
    /// 以下情况返回 `None`，后端不得自行创建部分表面：
    ///
    /// - 当前宿主策略是 [`PopupHosting::InWindow`]；
    /// - 没有打开且已布局的可见浮层；
    /// - 可见浮层超过 8 个；
    /// - 快照内出现重复浮层 id。
    ///
    /// 可见模态浮层仍会出现在诊断栈中，并把
    /// [`NativePopupStack::modal_present`] 置为 `true`；此时整栈 `native`
    /// 均为 `false`，P1b 后端看到该标志必须整栈回退窗口内 Overlay。只有零矩形
    /// 模态时不会返回空栈，而是统一返回 `None`。
    pub fn native_popup_stack(&mut self) -> Option<NativePopupStack> {
        self.prune_stale_pending_ime();
        let pointer_capture_loss_epoch = self.refresh_pointer_capture_loss_epoch();
        let desired = self.build_native_popup_stack_state();
        if self.last_native_popup_stack.as_ref() != desired.as_ref()
            || self.last_native_pointer_capture_loss_epoch != pointer_capture_loss_epoch
        {
            self.native_popup_stack_generation = self.native_popup_stack_generation.wrapping_add(1);
            self.last_native_popup_stack = desired.clone();
            self.last_native_pointer_capture_loss_epoch = pointer_capture_loss_epoch;
        }
        desired.map(|state| NativePopupStack {
            generation: self.native_popup_stack_generation,
            layers: state.layers,
            focus_owner: state.focus_owner,
            pointer_owner: state.pointer_owner,
            ime_anchor: state.ime_anchor,
            modal_present: state.modal_present,
        })
    }

    /// 当前失效捕获的稳定 epoch；没有待确认 Lost 时为 `None`。
    ///
    /// 该值由 [`Self::native_popup_stack`] 首次观察到失效捕获时分配，重复查询
    /// 保持不变。平台只能把同一 epoch 作为 [`Self::acknowledge_pointer_capture_lost`]
    /// 的参数；旧 epoch 或普通有效捕获都不能被它清除。
    pub fn pointer_capture_loss_epoch(&self) -> Option<u64> {
        let pending = self.pending_pointer_capture_loss.as_ref()?;
        self.captures
            .iter()
            .any(|cap| {
                !self.capture_is_valid(cap)
                    && pending.owner == cap.owner
                    && pending.target == cap.target
            })
            .then_some(pending.epoch)
    }

    /// 刷新待确认的失效捕获 epoch，但**不改变** capture 状态。
    ///
    /// 同一 owner/target 的重复失效复用 epoch；capture 恢复有效或消失时丢弃
    /// 待确认状态。真正的清理只在 [`Self::acknowledge_pointer_capture_lost`]
    /// 或平台直接调用 [`Self::notify_pointer_capture_lost`] 时执行。
    fn refresh_pointer_capture_loss_epoch(&mut self) -> Option<u64> {
        let Some(capture) = self.captures.iter().find(|cap| !self.capture_is_valid(cap)) else {
            self.pending_pointer_capture_loss = None;
            return None;
        };
        if let Some(pending) = self.pending_pointer_capture_loss.as_ref() {
            if pending.owner == capture.owner && pending.target == capture.target {
                return Some(pending.epoch);
            }
        }
        self.pointer_capture_loss_epoch = self.pointer_capture_loss_epoch.wrapping_add(1);
        let epoch = self.pointer_capture_loss_epoch;
        self.pending_pointer_capture_loss = Some(PendingPointerCaptureLoss {
            epoch,
            owner: capture.owner.clone(),
            target: capture.target.clone(),
        });
        Some(epoch)
    }

    /// 丢弃属于已隐藏、零矩形或已关闭浮层的 IME 候选点。
    ///
    /// 候选点只是某次事件里的瞬时请求；浮层不可见后不能把它重新套到同 id
    /// 的新表面或重新打开的层上。
    fn prune_stale_pending_ime(&mut self) {
        let Some(PopupFocusOwner::Popup(id)) = self.pending_ime_owner.clone() else {
            return;
        };
        if !self
            .popups
            .iter()
            .any(|popup| popup.id == id && popup_is_visible(popup) && !popup.rect.is_empty())
        {
            self.clear_pending_ime();
        }
    }

    /// 关闭指定浮层前丢弃它拥有的 IME 候选点。
    fn clear_pending_ime_for_popup(&mut self, popup_id: &str) {
        if matches!(
            self.pending_ime_owner.as_ref(),
            Some(PopupFocusOwner::Popup(owner)) if owner == popup_id
        ) {
            self.clear_pending_ime();
        }
    }

    /// 丢弃当前 IME 候选点及其来源 owner。
    fn clear_pending_ime(&mut self) {
        self.pending_ime = None;
        self.pending_ime_owner = None;
    }

    /// 构造用于 generation 比较的当前栈内容。
    ///
    /// 所有失败（超限、重复 id、非原生宿主）都折叠为 `None`；调用方不会拿到
    /// 半合法的层列表。
    fn build_native_popup_stack_state(&self) -> Option<NativePopupStackState> {
        if self.popup_hosting != PopupHosting::NativeWhenClipped {
            return None;
        }

        let layers = self.collect_visible_popup_layers()?;
        let modal_present = layers.iter().any(|layer| layer.modal);
        let focus_owner = self.native_popup_focus_owner(&layers);
        let pointer_owner = self.native_popup_pointer_owner(&layers, modal_present);
        let ime_anchor = self.native_popup_ime_anchor(&layers, &focus_owner);

        Some(NativePopupStackState {
            layers,
            focus_owner,
            pointer_owner,
            ime_anchor,
            modal_present,
        })
    }

    /// 收集当前可见 popup 的只读层次快照。
    ///
    /// 这是 `native_popup_stack` 与调试快照共用的**纯函数**：不更新
    /// generation、不清 pending IME、不通知 capture。超过层数上限或出现
    /// 重复 popup id 时返回 `None`，让调用方做整栈失败闭合。
    fn collect_visible_popup_layers(&self) -> Option<Vec<NativePopupLayer>> {
        let mut seen = HashSet::new();
        let mut layers = Vec::new();
        for popup in self
            .popups
            .iter()
            .filter(|popup| popup_is_visible(popup) && !popup.rect.is_empty())
        {
            if layers.len() >= MAX_NATIVE_POPUP_LAYERS || !seen.insert(popup.id.as_str()) {
                return None;
            }
            layers.push(NativePopupLayer {
                id: popup.id.clone(),
                rect: popup.rect,
                anchor: popup.anchor,
                z_index: layers.len() as u32,
                modal: popup.modal,
                wants_focus: Self::popup_wants_focus(popup),
                native: popup.native,
            });
        }

        if layers.is_empty() {
            return None;
        }
        Some(layers)
    }

    /// 从可见层和当前焦点推导键盘/IME owner。
    fn native_popup_focus_owner(&self, layers: &[NativePopupLayer]) -> PopupFocusOwner {
        match self
            .focus
            .as_deref()
            .and_then(|focus| self.popup_id_owning_target(focus))
        {
            Some(id) if layers.iter().any(|layer| layer.id == id) => {
                PopupFocusOwner::Popup(id.to_string())
            }
            _ => PopupFocusOwner::Main,
        }
    }

    /// 从可见层、模态状态和当前 capture 推导指针 owner。
    fn native_popup_pointer_owner(
        &self,
        layers: &[NativePopupLayer],
        modal_present: bool,
    ) -> PopupPointerOwner {
        match self.primary_capture() {
            None => PopupPointerOwner::Main,
            Some(capture) if !self.capture_is_valid(capture) => PopupPointerOwner::Lost,
            Some(capture) => match &capture.owner {
                CaptureOwner::Main => PopupPointerOwner::Main,
                CaptureOwner::Popup(id)
                    if !modal_present && layers.last().is_some_and(|layer| layer.id == *id) =>
                {
                    PopupPointerOwner::Popup(id.clone())
                }
                CaptureOwner::Popup(_) => PopupPointerOwner::Lost,
            },
        }
    }

    /// 某个事件目标所属的打开浮层 id；主树目标返回 `None`。
    fn popup_id_owning_target(&self, target: &str) -> Option<&str> {
        let target = if target.is_empty() {
            self.focus.as_deref()?
        } else {
            target
        };
        self.open_popup_index_of(target)
            .map(|index| self.popups[index].id.as_str())
    }

    /// 把最近一次 IME 候选点换算到所有权者坐标系。
    ///
    /// 现有 `EventCtx::set_ime_candidate` 输入的是主窗口客户区坐标；浮层拥有
    /// 候选点时减去该层原点，得到契约要求的 owner-local 坐标。
    fn native_popup_ime_anchor(
        &self,
        layers: &[NativePopupLayer],
        focus_owner: &PopupFocusOwner,
    ) -> Option<PopupImeAnchor> {
        let pos = self.pending_ime?;
        let owner = self.pending_ime_owner.clone()?;
        if &owner != focus_owner {
            return None;
        }
        match owner {
            PopupFocusOwner::Main => Some(PopupImeAnchor {
                owner: PopupFocusOwner::Main,
                rect: Rect::new(pos.x, pos.y, 0.0, 0.0),
            }),
            PopupFocusOwner::Popup(id) => {
                let layer = layers.iter().find(|layer| layer.id == id)?;
                Some(PopupImeAnchor {
                    owner: PopupFocusOwner::Popup(id),
                    rect: Rect::new(pos.x - layer.rect.x, pos.y - layer.rect.y, 0.0, 0.0),
                })
            }
        }
    }

    /// 取一个浮层内部控件的可变引用，并在回调后统一失效缓存。
    ///
    /// 回调返回后，框架会使该浮层子树（含根节点）的布局缓存失效、请求下一次布局
    /// 并整窗标脏，避免调用方漏掉 `invalidate` / `mark_layout_dirty`。回调不得增删/
    /// 替换浮层内部子控件或修改任何节点 id；结构性变更请关闭并用新控件重新打开浮层。
    /// 调试构建会在回调后断言控件 id 与子树结构保持不变。
    pub fn with_popup_mut(&mut self, id: &str, f: &mut dyn FnMut(&mut dyn Widget)) -> bool {
        let Some(index) = self.popups.iter().position(|popup| popup.id() == id) else {
            return false;
        };
        let widget = self.popups[index].widget.as_mut();
        #[cfg(debug_assertions)]
        let structure_before = debug_widget_structure_snapshot(widget);
        f(widget);
        #[cfg(debug_assertions)]
        debug_assert!(
            structure_before == debug_widget_structure_snapshot(widget),
            "UiTree::with_popup_mut callback must not change widget ids or child structure; \
             close and reopen the popup with new widgets instead"
        );
        self.invalidate_after_widget_mutation(id);
        true
    }

    /// 以“仅视觉/语义状态变化”事务修改浮层根控件。
    ///
    /// 与 [`Self::with_popup_mut`] 相比，本入口不会吊销布局缓存、请求重排或
    /// 无条件整窗标脏。适用于 `selected`、`checked`、悬停/按下等不改变控件
    /// 内在尺寸、子结构或索引可见性的状态切换。
    ///
    /// 调用方契约：
    /// - 回调只能修改目标控件自身的视觉/语义状态，不得增删/替换/重排子控件、
    ///   修改 id，或改变 `layout_version`、`is_open`、`visibility`、`disabled`、
    ///   `focusable`、`modal`、`clip` 等布局/索引相关状态；
    /// - 不得扩大 `ink_overflow` 足迹。若需要改变尺寸、布局或裁剪，请改用
    ///   [`Self::with_popup_mut`]（或关闭后重新打开浮层）。
    ///
    /// 返回：浮层不存在时为 `false`；找到并执行回调后为 `true`。
    ///
    /// 副作用：登记并立即刷新目标根节点的语义面（可见语义变化会推进
    /// `effective_revision`）；对窗口内可见浮层按根矩形加子树墨迹边距做局部标脏。
    /// 隐藏、尚未布局或由平台原生表面托管的浮层保守退化为整窗标脏，以便宿主
    /// 帧循环与原生表面被唤醒；**不会**请求重新布局。调试构建会在回调后断言
    /// 结构及布局相关状态保持不变，违反契约会 panic。
    pub fn with_popup_state_mut(&mut self, id: &str, f: &mut dyn FnMut(&mut dyn Widget)) -> bool {
        let Some(index) = self.popups.iter().position(|popup| popup.id() == id) else {
            return false;
        };
        let widget = self.popups[index].widget.as_mut();
        #[cfg(debug_assertions)]
        let transaction_before = debug_widget_transaction_snapshot(widget);
        f(widget);
        #[cfg(debug_assertions)]
        debug_assert!(
            transaction_before == debug_widget_transaction_snapshot(widget),
            "UiTree::with_popup_state_mut callback must not change widget ids, child structure, \
             layout version, or layout/index-affecting attributes; use with_popup_mut instead"
        );

        let native = self.popups[index].native;
        let visible = popup_is_visible(&self.popups[index]);
        let indexed = self
            .nodes
            .get(&crate::layout::id_key(id))
            .copied()
            .filter(|data| !data.rect.is_empty());
        let dirty = if native || !visible {
            None
        } else {
            indexed.map(|data| {
                let ink =
                    indexed_subtree_ink_margin(self.popups[index].widget.as_ref(), &self.nodes)
                        .unwrap_or(data.ink);
                (data.rect, ink)
            })
        };
        self.finish_state_only_mutation(id, dirty);
        true
    }

    /// 完成一次仅状态更新的公共收尾：局部标脏或保守整窗标脏，并刷新语义。
    fn finish_state_only_mutation(&mut self, id: &str, dirty: Option<(Rect, f32)>) {
        match dirty {
            Some((rect, margin)) => self.add_dirty_rect_with_margin(rect, margin),
            None => self.invalidate_all(),
        }
        self.pending_semantic.insert(id.to_string());
        self.refresh_semantics();
    }

    /// 原始可变回调结束后的保守事务：布局缓存、下一帧重排、整窗重绘与语义复查。
    ///
    /// 除了标脏目标节点及其祖先，还会吊销其可见子树的后代缓存条目。原因是回调
    /// 可能通过向下转型修改容器内部状态，而浮层根节点本身又是直接 measure、不经过
    /// `LayoutCache` 的，只标根键不足以让缓存的子节点重新测量。
    fn invalidate_after_widget_mutation(&mut self, id: &str) {
        self.mark_layout_dirty(id);
        let descendants = self
            .find(id)
            .or_else(|| {
                self.popups
                    .iter()
                    .rev()
                    .find_map(|popup| find_in(popup.widget.as_ref(), id))
            })
            .map(|node| collect_ids(node).into_iter().skip(1));
        if let Some(ids) = descendants {
            for descendant_id in ids {
                self.cache.forget(crate::layout::id_key(&descendant_id));
            }
        }
        self.request_layout();
        self.invalidate_all();
    }

    /// 按**像素矩形**标脏（不查树、不找节点）。
    ///
    /// 输入：`rect`（屏幕坐标，会被裁到视口内）。
    /// 副作用：并入脏区；空矩形或完全在视口外时什么也不做。
    /// 用在：流式输出、光标闪烁、单行刷新——
    /// 调用方已知那块区域需要重画，不必为了拿到矩形去遍历树。
    /// 注意：它**不会**触发重排；尺寸变了请另外 `mark_layout_dirty(id)`。
    pub fn invalidate_rect(&mut self, rect: Rect) {
        // Apply the margin **before** clipping: a logical rect just outside the viewport
        // can still have its ink margin overlap visible pixels. `add_dirty_rect` ignores
        // empty/outside results after clipping.
        self.add_dirty_rect(rect);
    }

    /// 标记某节点的尺寸可能变化（等价于组件返回 `EventResult::Relayout` 的效果）。
    ///
    /// 输入：`id`。不存在的 id 会被忽略（`cache.mark_dirty` 内部处理）。
    /// 返回：无。
    /// 副作用：只标布局失效，**不**标脏区——下一帧 `layout()` 会重算，
    /// 但要在 `layout` 之后再调 `invalidate`/`invalidate_all` 才会重绘。
    pub fn mark_layout_dirty(&mut self, id: &str) {
        self.cache.mark_dirty(id);
        // 祖先装饰语义（例如 FormField 把标签/错误挂到子控件）不会改变子节点
        // 自身的 `revision()`；布局失效时把整棵子树登记进语义复查，让装饰
        // 目标切换与旧目标清除都能在同一帧推进 revision。
        let ids = self
            .find(id)
            .or_else(|| {
                self.popups
                    .iter()
                    .rev()
                    .find_map(|popup| find_in(popup.widget.as_ref(), id))
            })
            .map(collect_ids);
        if let Some(ids) = ids {
            for pending_id in ids {
                if !self.pending_semantic.contains(&pending_id) {
                    self.pending_semantic.insert(pending_id);
                }
            }
        }
    }

    /// **请求下一次 `layout()` 重新布局整棵树**。
    ///
    /// 输入：无。返回：无。
    /// 副作用：置 `layout_requested = true` → 下一帧 `take_layout_request()` 返回 `true`，
    /// 主循环据此调用 `relayout`（`y901-backend-common::run_loop` 的步骤 3）。
    ///
    /// **何时必须调用**：**结构性变更**（增删节点、切换布局模式、改变子节点数量）之后。
    /// 这类变更**不会**自动触发布局：
    /// - [`UiTree::mark_layout_dirty`] 只清**布局缓存**，让"下一次 layout"重算该节点，
    ///   但**不**请求 layout —— 没人请求，就永远不重算；
    /// - [`UiTree::invalidate`] / [`UiTree::invalidate_all`] 只标**脏区**（重绘），同样不触发布局。
    ///
    /// 典型误用：给容器新增子节点后只调 `invalidate`，于是新子节点**从未被 arrange**，
    /// 表现为"控件画在了旧位置/别的位置"。
    pub fn request_layout(&mut self) {
        self.layout_requested = true;
    }

    /// 上一次 `layout()` 的统计（测量次数 / arrange 次数 / 是否被整体跳过）。
    ///
    /// 只读、无副作用，用于诊断"缓存是否生效"。
    /// 注意它反映的是**最近一次** `layout()`；从未布局过时各计数为 0、`skipped` 为 false。
    pub fn layout_stats(&self) -> crate::layout::LayoutStats {
        self.cache.stats()
    }

    /// 根节点（只读）。根节点的 `rect` 即整窗。
    ///
    /// 无副作用；仓库里不存在"没有根"的状态，因此调用方不需要判空。
    pub fn root(&self) -> &dyn Widget {
        self.root.as_ref()
    }

    /// 根节点（可变）。
    ///
    /// **危险**：绕过框架直接改根节点不会触发缓存失效、索引重建、焦点/捕获校正或
    /// 挂载/卸载生命周期。只给测试与诊断读取状态用；换整棵树请用
    /// [`UiTree::replace_root`] / [`UiTree::try_replace_root`]，改子结构请用
    /// [`UiTree::add_node`] / [`UiTree::insert_node`] / [`UiTree::remove_node`]。
    /// 调试构建可用 [`UiTree::debug_verify_invariants`] 检查索引与绘制序是否已脱节。
    pub fn root_mut(&mut self) -> &mut dyn Widget {
        self.root.as_mut()
    }

    /// 用一棵全新的主树替换当前根控件。
    ///
    /// 行为：
    /// - 卸载旧主树（递归 `on_unmount` / `release_textures`），挂载新树；
    /// - 清空节点索引、绘制/命中顺序、焦点路径与布局缓存，并请求下一次布局和整窗重绘；
    /// - 记录替换前的焦点 id；若新主树里存在同 id 且可聚焦、未禁用、路径打开，
    ///   则按原焦点来源重新派发 `Focus(true)` 恢复焦点与 `:focus-visible` 可见性；
    /// - 记录替换前主树的指针捕获；若新主树里存在同 id 且未禁用、路径打开的目标，
    ///   则把捕获迁移到新节点，不触发 `pointer_capture_lost`。目标消失或被禁用时
    ///   才按丢失处理并通知旧控件。
    /// - 活动中的控件间拖放若源或当前目标在新主树里消失/隐藏/禁用，会先按取消
    ///   语义通知旧目标与旧源，避免松手时向尚未协商的新节点投递 `Drop`；指针捕获
    ///   仍按稳定 id 正常迁移。
    /// - 作废旧树尚未消费的命令：合成 `Focus(false)`、旧树卸载等产生的命令仍归旧代，
    ///   新树挂载前切换到新代；仅新树后续产生的命令可被 runtime 消费。
    ///
    /// 返回：`true` 表示旧焦点已在新树中恢复；`false` 表示没有旧焦点或无法恢复。
    ///
    /// **v1 限制**：所有浮层（popups）会在替换时关闭并清空，不迁移浮层及其内部
    /// 控件状态。需要保留浮层时，应先自行保存其状态，再在替换后重新打开。
    ///
    /// # Panics
    ///
    /// 新根子树内存在重复 Widget id 时 panic；旧树与浮层保持不变。需要可恢复错误时
    /// 使用 [`Self::try_replace_root`]。
    pub fn replace_root(&mut self, root: Box<dyn Widget>) -> bool {
        self.try_replace_root(root)
            .unwrap_or_else(|error| panic!("UiTree::replace_root: {error}"))
    }

    /// 用一棵全新的主树替换当前根控件；重复 id 时返回错误且不改动旧树。
    ///
    /// 校验发生在关闭浮层、卸载旧树和改写任何缓存之前。成功时返回值的语义与
    /// [`Self::replace_root`] 相同。
    pub fn try_replace_root(&mut self, root: Box<dyn Widget>) -> Result<bool, DuplicateWidgetIds> {
        self.try_replace_root_with_states_internal(root, None)
    }

    /// 用新主树替换当前根控件，并在恢复焦点**之前**迁移控件内部状态。
    ///
    /// 与 [`Self::replace_root`] 的唯一差异：`states`（通常来自
    /// [`Self::save_widget_states`]）会在新树挂载后立即恢复，因此自定义控件
    /// 在 `Focus(true)` 处理器里看到的已经是迁移后的内部状态。
    ///
    /// # Panics
    ///
    /// 新根子树内存在重复 Widget id 时 panic；旧树与浮层保持不变。需要可恢复错误时
    /// 使用 [`Self::try_replace_root_with_widget_states`]。
    pub fn replace_root_with_widget_states(
        &mut self,
        root: Box<dyn Widget>,
        states: WidgetStateMap,
    ) -> bool {
        self.try_replace_root_with_widget_states(root, states)
            .unwrap_or_else(|error| panic!("UiTree::replace_root_with_widget_states: {error}"))
    }

    /// 用新主树替换当前根控件并迁移控件状态；重复 id 时返回错误且不改动旧树。
    ///
    /// 与 [`Self::replace_root_with_widget_states`] 的差异仅是错误通过 `Result`
    /// 返回；校验仍发生在关闭浮层、卸载旧树和恢复状态之前。
    pub fn try_replace_root_with_widget_states(
        &mut self,
        root: Box<dyn Widget>,
        states: WidgetStateMap,
    ) -> Result<bool, DuplicateWidgetIds> {
        self.try_replace_root_with_states_internal(root, Some(states))
    }

    fn try_replace_root_with_states_internal(
        &mut self,
        root: Box<dyn Widget>,
        states: Option<WidgetStateMap>,
    ) -> Result<bool, DuplicateWidgetIds> {
        let duplicates = Self::duplicate_ids_in(root.as_ref());
        if !duplicates.is_empty() {
            return Err(DuplicateWidgetIds::new(duplicates));
        }
        // 浮层不在主树里，v1 直接关闭；关闭过程会清理捕获、IME 与焦点引用。
        self.close_all_popups();
        // Popup teardown 可能把焦点恢复回背景节点；必须在这之后捕获有效焦点，
        // 否则旧 Popup 子项会覆盖背景恢复结果，在新树里查不到而丢焦点。
        let previous_focus = self.focus.clone();
        let previous_focus_source = self.focus_source;

        // 拖放会话保存的是两个具体控件的交互身份。整树替换后同 id 的新控件
        // 尚未收到 `DragStart`/`DragEnter`，若源或当前目标已不在新树里，继续
        // 保留会话会让后续 MouseUp 向未协商过的新控件投递 Drop。先把旧会话
        // 按取消语义收尾；仍存在的指针捕获由下面按 id 正常迁移。
        let drag_invalid = self.drag.as_ref().is_some_and(|session| {
            !widget_identity_available_in(root.as_ref(), &session.source)
                || session
                    .target
                    .as_deref()
                    .is_some_and(|target| !widget_identity_available_in(root.as_ref(), target))
        });
        let cancelled_drag_pointer = if drag_invalid {
            let pointer = self.drag.as_ref().map(|session| session.pointer);
            self.cancel_drag_if_any();
            pointer
        } else {
            None
        };

        // 主树内正在进行的拖拽 / 指针捕获按稳定 id 迁移到新树：同 key 的控件
        // 在逻辑上是同一交互目标，整树重建不应粗暴打断手势。旧树里目标不存在
        // 或新树里目标被禁用/关闭时才走 lost 路径。
        let mut preserved_captures = Vec::new();
        let mut lost_captures = Vec::new();
        for cap in std::mem::take(&mut self.captures) {
            if !matches!(cap.owner, CaptureOwner::Main) {
                self.notify_capture_lost_in(&cap);
                continue;
            }
            let path = find_path_in(root.as_ref(), &cap.target).filter(|path| {
                path_is_open_in(root.as_ref(), path)
                    && node_at_path_in(root.as_ref(), path)
                        .is_some_and(|node| node.id() == cap.target && !node.is_disabled())
            });
            match path {
                Some(path) => preserved_captures.push((cap, path)),
                None => {
                    self.notify_capture_lost_in(&cap);
                    lost_captures.push(cap);
                }
            }
        }

        // 旧焦点若仍在主树里，先通知控件失焦，再拆除旧树。
        if let Some(focus) = self.focus.clone() {
            if self.find_path(&focus).is_some() {
                let _ = self.send_focus_without_followups(&focus, false);
            }
        }
        if !preserved_captures.is_empty() {
            // 不通知旧控件：捕获按 id 迁移到新树中的对应控件。
            self.pending_pointer_capture_loss = None;
        } else {
            self.pointer_button = None;
        }
        self.focus = None;
        self.focus_path = None;
        self.focus_source = None;
        self.focus_visible = true;
        self.pending_focus_blurs.clear();
        self.hovered = None;
        self.dismiss_guards.clear();
        self.pending_pointer_capture_loss = None;
        self.relayout_from = None;
        self.clear_pending_ime();
        self.deferred_popup_closes.clear();
        self.deferred_popup_requests.clear();

        let old_root = std::mem::replace(&mut self.root, root);
        forget_recursive(old_root.as_ref(), self);
        let mut releases = Vec::new();
        unmount_recursive(old_root, &mut releases);
        self.pending_texture_releases.extend(releases);

        // 旧索引、缓存和语义基线都属于已被卸载的实例，不能留给新树复用。
        self.nodes.clear();
        self.spare.clear();
        self.paint_order.clear();
        self.focus_order.clear();
        self.modal_root = None;
        self.cache.clear();
        self.generations.clear();
        self.last_semantic.clear();
        self.rev.clear();
        self.pending_semantic.clear();

        // 旧树已完成失焦与卸载；从这里开始产生的命令都属于新树。旧代待消费命令
        // 也不能跨树执行：新 registry 可能把同 id/同名命令解析到完全不同的控件。
        let command_generation = self.next_generation;
        self.next_generation += 1;
        self.command_generation = command_generation;
        self.pending
            .retain(|pending| pending.generation == command_generation);

        let invalidation = self.invalidation_queue.clone();
        mount_recursive(self.root.as_mut(), &invalidation);
        let generation = self.next_generation;
        self.next_generation += 1;
        for id in collect_ids(self.root.as_ref()) {
            self.generations.insert(id.clone(), generation);
            self.pending_semantic.insert(id);
        }

        self.layout_requested = true;
        self.dirty = DirtyRegion::full();
        self.sync_focus_scopes();
        self.rebuild_focus_order();

        if let Some(states) = states {
            self.restore_widget_states(states);
        }
        // 状态快照可能来自旧树里仍处于拖拽中的实例；这些目标在新树里已经
        // 被关闭/禁用，捕获没有迁移。恢复后必须再通知新实例一次 lost，
        // 清掉快照里带回的 dragging/capture_owned，避免重新启用后出现幽灵拖拽。
        for cap in &lost_captures {
            self.notify_capture_lost_in(cap);
        }

        let restored_focus = previous_focus.is_some_and(|id| {
            self.target_is_focusable(&id)
                && self
                    .set_focus_with_source(
                        Some(id),
                        previous_focus_source.unwrap_or(FocusSource::Programmatic),
                    )
                    .is_ok()
        });

        for (mut cap, path) in preserved_captures {
            cap.path = path;
            if self.capture_is_valid(&cap) {
                self.set_capture(cap);
            } else {
                // 新树结构（如新出现的模态门禁）让迁移不再合法：此时旧节点
                // 已卸载，只需通知新节点丢失并清空手势。
                let pointer = cap.pointer;
                self.notify_capture_lost_in(&cap);
                if self.capture_for(pointer).is_none() && pointer == PointerId::MOUSE {
                    self.pointer_button = None;
                }
            }
        }
        if let Some(pointer) = cancelled_drag_pointer {
            if self.capture_for(pointer).is_none() && pointer == PointerId::MOUSE {
                self.pointer_button = None;
            }
        }

        Ok(restored_focus)
    }

    /// 保存主树中所有控件声明的可迁移内部状态。
    ///
    /// 遍历只走真实 widget 的逻辑子节点（含 Dock 隐藏面板），不包含浮层或虚拟无障碍节点。
    /// 只有 [`Widget::save_state`] 返回 `Some` 的节点会以 id 为键写入结果；
    /// 同一棵树内 id 唯一，因此不会发生覆盖。
    pub fn save_widget_states(&self) -> WidgetStateMap {
        fn walk(node: &dyn Widget, out: &mut WidgetStateMap) {
            if let Some(state) = node.save_state() {
                out.insert(node.id().to_string(), state);
            }
            node.for_each_state_child(&mut |child| walk(child, out));
        }

        let mut out = WidgetStateMap::new();
        walk(self.root.as_ref(), &mut out);
        out
    }

    /// 按 id 把状态恢复到当前主树。
    ///
    /// 缺失的 id 会被忽略；控件收到类型不匹配的状态时也必须安全忽略。
    /// 恢复成功后请求下一次布局和整窗重绘，因为文本、选区或滚动偏移可能改变
    /// 内容尺寸与子节点位置。浮层不参与恢复。
    pub fn restore_widget_states(&mut self, mut states: WidgetStateMap) {
        fn walk(node: &mut dyn Widget, states: &mut WidgetStateMap) {
            if let Some(state) = states.remove(node.id()) {
                node.restore_state(state);
            }
            node.for_each_state_child_mut(&mut |child| walk(child, states));
        }

        if states.is_empty() {
            return;
        }
        walk(self.root.as_mut(), &mut states);
        self.cache.clear();
        self.layout_requested = true;
        self.dirty = DirtyRegion::full();
    }

    /// 上一次布局使用的视口尺寸（逻辑像素）。
    ///
    /// 无副作用；首次布局前是 `Size::ZERO`。
    pub fn viewport(&self) -> Size {
        self.viewport
    }

    /// 当前持有键盘焦点的节点 id。
    ///
    /// 无副作用。这是**框架焦点**的权威来源；组件内部的 `focused` 字段只是镜像。
    pub fn focus(&self) -> Option<&str> {
        self.focus.as_deref()
    }

    /// 当前焦点的来源（指针 / 键盘 / 程序化）；无焦点时返回 `None`。
    ///
    /// 用于实现 `:focus-visible` 语义与调试：键盘遍历会显示焦点环，
    /// 指针点击引发的聚焦默认不显示，程序化聚焦显示。
    pub fn focus_source(&self) -> Option<FocusSource> {
        self.focus.as_ref()?;
        self.focus_source
    }

    /// 当前焦点是否应显示焦点环（`:focus-visible`）。
    pub fn focus_visible(&self) -> bool {
        self.focus.is_some() && self.focus_visible
    }

    /// 路径上所有祖先（含根、含自身）是否都处于打开且可见状态。
    ///
    /// 输入：从根开始的子节点下标路径（`find_path` 的返回值）。
    /// 返回：`true` = 整条路径可见；`false` = 路径越界，或任一节点已关闭/隐藏。
    /// 失败：路径非法时返回 `false`（不 panic）。
    ///
    /// 用途：`set_focus` 用它拒绝"把焦点送进关闭子树"——与 `rebuild_indices` /
    /// `render_pass` / `cursor_at` / `rebuild_focus_order` 的 `is_open` 跳过保持一致。
    fn path_is_open(&self, path: &[usize]) -> bool {
        path_is_open_in(self.root.as_ref(), path)
    }

    /// 切换焦点。事件走完整的三阶段路由，因此可以被"焦点守卫"否决。
    ///
    /// - `Focus(false)` 先发给旧节点：它在 Capture/Target 里调 `ctx.veto_focus()`
    ///   就能阻止焦点离开（例如表单未填完）；
    /// - `Focus(true)` 再发给新节点，同样可否决（例如目标暂不可用）。
    ///
    /// Modal 或显式焦点作用域打开时，主树焦点被限制在对应子树内。
    ///
    /// # 错误
    ///
    /// - [`FocusError::NotFound`]：目标 id 不存在；
    /// - [`FocusError::NotFocusable`]：目标不可聚焦、已禁用或属于关闭的浮层；
    /// - [`FocusError::Vetoed`]：旧焦点、新目标、Modal 或焦点作用域拒绝了这次变更。
    pub fn set_focus(&mut self, id: Option<String>) -> Result<(), FocusError> {
        self.set_focus_with_source(id, FocusSource::Programmatic)
    }

    fn set_focus_with_source(
        &mut self,
        id: Option<String>,
        source: FocusSource,
    ) -> Result<(), FocusError> {
        if self.in_focus_change {
            return Err(FocusError::Vetoed); // 焦点事件里再改焦点：直接拒绝，防重入
        }
        self.normalize_modal_root();
        if !self.focus_scopes.is_empty() && self.sync_focus_scopes() {
            self.rebuild_focus_order();
        }
        // 模态浮层不在主树里，不能依赖 `modal_root`。存在模态浮层时，
        // 任何主树或其他浮层上的焦点请求都必须拒绝，否则会把焦点抢回背景，
        // 而键盘派发仍只允许模态层，形成“模态打开但键盘失效”的状态。
        if let Some(target) = id.as_deref() {
            if let Some(modal_index) = self
                .popups
                .iter()
                .rposition(|popup| popup.modal && popup_is_visible(popup))
            {
                if self.popup_index_of(target) != Some(modal_index) {
                    return Err(FocusError::Vetoed);
                }
            }
        }
        if let Some(target) = &id {
            // 浯层内的控件不在树里（不参与 `find_path`）：单独走一条路。
            if self.find_path(target).is_none() {
                let Some(idx) = self.popup_index_of(target) else {
                    return Err(FocusError::NotFound);
                };
                if !Self::popup_target_is_focusable(&self.popups[idx], target) {
                    return Err(FocusError::NotFocusable);
                }
                return self.apply_focus_change(id, source);
            }
            let Some(path) = self.find_path(target) else {
                return Err(FocusError::NotFound);
            };
            if let Some(scope) = self.active_focus_scope_path() {
                if !path.starts_with(&scope) {
                    return Err(FocusError::Vetoed);
                }
            }
            // 条件 3：路径上所有祖先（含自身）必须 open。
            // 否则焦点会被送进"关闭的 Dialog"里——画不出来、点不到，却能收键盘。
            if !self.path_is_open(&path) {
                return Err(FocusError::NotFocusable);
            }
            // 条件 4：目标必须可聚焦且未禁用（与 focus_order 的收集条件一致）。
            let Some(widget) = self.node_at_ref(&path) else {
                return Err(FocusError::NotFound);
            };
            if !widget.focusable() || path_has_disabled(self.root.as_ref(), &path) {
                return Err(FocusError::NotFocusable);
            }
        }
        self.apply_focus_change(id, source)
    }

    /// 清理已经关闭/不再是模态的旧 `modal_root`。
    ///
    /// 场景：`CommandPalette::close_in_event()` 先把 `open=false`，再在同一
    /// 事件里请求归还焦点；下一次 `layout()` 才会重建 `modal_root`。如果这里
    /// 继续拿旧路径做门禁，`set_focus(editor)` 会被已关闭的面板以 `Vetoed`
    /// 拒绝，焦点永久卡在不可见控件上。
    ///
    /// 只在作用域已失效时清理并重建焦点顺序；正常模态态没有额外开销。
    fn normalize_modal_root(&mut self) {
        let Some(scope) = self.modal_root.clone() else {
            return;
        };
        let live = self.path_is_open(&scope)
            && self.node_at_ref(&scope).is_some_and(|node| node.is_modal());
        if !live {
            self.modal_root = None;
            self.rebuild_focus_order();
        }
    }

    /// 真正改焦点：给旧节点发 `Focus(false)`、给新节点发 `Focus(true)`。
    ///
    /// 输入：目标 id（`None` = 取消焦点）。返回：焦点是否提交成功。
    fn apply_focus_change(
        &mut self,
        id: Option<String>,
        source: FocusSource,
    ) -> Result<(), FocusError> {
        if self.focus == id {
            if id.is_some() {
                let previous_source = self.focus_source;
                let visible = source.shows_focus_ring();
                let visibility_changed = self.focus_visible != visible;
                self.focus_source = Some(source);
                if visibility_changed {
                    self.focus_visible = visible;
                    if let Some(current) = self.focus.clone() {
                        self.in_focus_change = true;
                        let allowed = self.send_focus(&current, true);
                        self.in_focus_change = false;
                        if !allowed {
                            self.focus_source = previous_source;
                            self.focus_visible = !visible;
                            return Err(FocusError::Vetoed);
                        }
                        self.invalidate(&current);
                    }
                }
            }
            return Ok(());
        }

        // 候选点属于旧焦点目标。先丢弃，再派发 Focus：新目标可以在自己的
        // Focus(true) 处理器里提交一份新的候选，不会被这次清理误删。
        self.clear_pending_ime();
        let previous = self.focus.clone();
        let previous_source = self.focus_source;
        let previous_visible = self.focus_visible;
        self.in_focus_change = true;
        let mut blur_allowed = true;

        if let Some(old) = self.focus.clone() {
            blur_allowed = self.send_focus(&old, false);
        }
        let mut focus_allowed = true;
        if blur_allowed {
            if let Some(new) = id.clone() {
                // `Focus(true)` 处理器读 `EventCtx::is_focus_visible()`：先写入
                // 本次事务的目标可见性，若被否决再回滚。
                self.focus_source = Some(source);
                self.focus_visible = source.shows_focus_ring();
                focus_allowed = self.send_focus(&new, true);
            }
        }

        // 新目标在 `Focus(true)` 里 veto 时，旧控件已经收到过
        // `Focus(false)`；必须把真实的 `Focus(true)` 再派回去，不能只保留
        // `UiTree.focus` 字段而让控件的 `focused` 镜像停在 false。
        let mut rollback_failed = false;
        if blur_allowed && !focus_allowed {
            self.focus_source = previous_source;
            self.focus_visible = previous_visible;
            if let Some(old) = previous.as_deref() {
                rollback_failed = !self.send_focus(old, true);
            }
        }

        self.in_focus_change = false;

        if !blur_allowed || !focus_allowed {
            // 回滚自身也被 veto：旧控件已经明确拒绝重新获得焦点，树不能再
            // 保留一个"框架说聚焦、控件镜像却是 false"的旧 id。清空焦点，
            // 让下一次 `set_focus` 可以从干净状态重新开始。
            self.focus_source = previous_source;
            self.focus_visible = previous_visible;
            if rollback_failed {
                self.focus = None;
                self.focus_path = None;
                self.focus_source = None;
                self.focus_visible = true;
            }
            if let Some(old) = previous.as_deref() {
                self.invalidate(old);
            }
            if let Some(new) = id.as_deref() {
                self.invalidate(new);
            }
            self.flush_deferred_popup_ops();
            return Err(FocusError::Vetoed);
        }

        self.focus = id;
        self.focus_path = self.focus.as_deref().and_then(|f| self.find_path(f));
        self.focus_source = self.focus.as_ref().map(|_| source);
        self.focus_visible = self
            .focus
            .as_ref()
            .is_none_or(|_| source.shows_focus_ring());
        // 焦点变化会改变旧节点的 `State::Focused` 外观与新节点的外观/光标；
        // 两者都必须进入脏区。只把 `Redraw` 返回给上层是不够的：像 Tab 遍历
        // 这样的框架内焦点移动不会再命中某个控件，也就没有别的标脏来源；
        // Web 端还会因为整帧 `Skipped` 而连 ARIA 镜像都不发布。
        if let Some(old) = previous.as_deref() {
            self.invalidate(old);
        }
        let current = self.focus.clone();
        if let Some(new) = current.as_deref() {
            self.invalidate(new);
        }
        // 焦点事件里提交的关闭/打开等结构操作，必须等焦点已经提交后再执行。
        // 这样事件处理器无法在 `send_focus` 返回前拆掉正在提交的目标。
        self.flush_deferred_popup_ops();
        Ok(())
    }

    /// 把一条 `Focus` 事件沿路径做三阶段派发。返回 false 表示被否决。
    fn send_focus(&mut self, id: &str, focused: bool) -> bool {
        self.send_focus_with(id, focused, true)
    }

    /// 只派发失焦通知，不执行本次事件产生的 focus/close/popup 请求。
    ///
    /// 关闭浮层时使用：浮层已经在拆除中，事件处理器不能再把树改回去；
    /// 但 Capture → Target → Bubble 三阶段仍然是真实的。
    fn send_focus_without_followups(&mut self, id: &str, focused: bool) -> bool {
        self.send_focus_with(id, focused, false)
    }

    fn send_focus_with(&mut self, id: &str, focused: bool, followups: bool) -> bool {
        if let Some(path) = self.find_path(id) {
            let mut ctx = self.event_ctx();
            ctx.target = self.target_buf_for_id(id);

            let _ = dispatch_rec(
                self.root.as_mut(),
                &path,
                &mut ctx,
                &UiEvent::Focus(focused),
            );

            let vetoed = ctx.focus_vetoed;
            let _ = self.finish_dispatch_with(ctx, EventResult::Ignored, followups);
            return !vetoed;
        }

        // 浮层控件不在主树路径里：在浮层自己的子树中解析路径，仍然走
        // Capture → Target → Bubble，不能因为主树找不到就静默成功。
        let Some(index) = self.popup_index_of(id) else {
            return true;
        };
        let Some(path) = find_path_in(self.popups[index].widget.as_ref(), id) else {
            return true;
        };
        let mut ctx = self.event_ctx();
        ctx.target = self.target_buf_for_id(id);

        let _ = dispatch_rec(
            self.popups[index].widget.as_mut(),
            &path,
            &mut ctx,
            &UiEvent::Focus(focused),
        );

        let vetoed = ctx.focus_vetoed;
        let _ = self.finish_dispatch_with(ctx, EventResult::Ignored, followups);
        !vetoed
    }

    // ---------- 动态挂载 / 卸载 ----------

    /// 响应式失效队列（组件在 on_mount 里会拿到它）。
    pub fn invalidation(&self) -> crate::signal::Invalidation {
        self.invalidation_queue.clone()
    }

    /// 安装/清除 Signal/State 失效队列的唤醒钩子（宿主注入事件循环唤醒）。
    ///
    /// 钩子在队列从空变非空时调用一次；宿主应只在里面做"唤醒事件循环"这类
    /// 轻量操作，不得重入 `UiTree`。`None` 表示清除。
    pub fn set_wake_hook(&self, hook: Option<std::rc::Rc<dyn Fn()>>) {
        self.invalidation_queue.set_wake_hook(hook);
    }

    /// 取一个**线程安全**的标脏句柄，交给后台任务。
    ///
    /// 返回：`Send + Sync` 的句柄。后台线程调用 `invalidate(id)` /
    /// `invalidate_all()` 之后，UI 线程下一帧
    /// [`UiTree::drain_external_invalidations`] 会把它合并进脏区。
    /// 副作用：无（只是 `Arc` 克隆，不借用树）。
    ///
    /// **它只通知"有变化"，不是线程安全的状态容器**：后台线程不能借此直接改组件字段，
    /// 跨线程数据必须由应用自己用 `Arc<Mutex<…>>` 管理，在 UI 线程 drain 后再写进组件。
    /// 组件的重绘请求仍走 [`crate::EventResult`]。
    pub fn invalidation_handle(&self) -> crate::invalidate::InvalidationHandle {
        self.external.clone()
    }

    /// 把后台线程的标脏请求合并进当前脏区（**框架内部接口**）。
    ///
    /// 返回：本次处理的请求数（0 = 没有后台请求）。
    /// 规则：`One(id)` → 该节点布局失效 + **只标该节点矩形** + 登记语义检查
    /// + 请求本帧重排；只要出现一条 `All` → 整窗脏区（合并取最强，不会漏块）。
    ///
    /// **必须在 `layout()` 之前调用**（主循环在 `window.resize` 之前 drain），
    /// 否则本帧按旧脏区布局、下一帧才重排。
    /// 注意：与 `UiTree::invalidate(id)` 一样，id 不存在时静默忽略。
    ///
    /// ## 为什么 `One` 不再升级成整窗
    ///
    /// 旧实现把 `One` 与 `All` 一视同仁（`whole_window` 是个死变量），理由是
    /// "后台改的往往是看不见的内容，整窗最稳妥"。代价是：**后台线程每敲一下
    /// 键盘/每来一条日志，就是一个 4K 整窗重绘 + 整帧上传**（`invalidate_all`
    /// 的注释里自己写着"不要每帧调用——它会让脏区剪枝完全失效"）。
    ///
    /// 正确性由两件事保证，不需要整窗：
    /// 1. `invalidate(&id)` 已经按**该节点自己的**矩形 + 墨迹外扩标脏；
    /// 2. 后台改数据通常会让尺寸变化，所以这里同时 `layout_requested = true`；
    ///    重排后 `mark_moved_map()` 会把"旧矩形 ∪ 新矩形"补进脏区 ——
    ///    尺寸变化、甚至节点消失（旧位置要擦掉）都被它覆盖。
    ///
    /// 真正"说不清是哪块"的场景（主题切换、整表换数据）由调用方显式用
    /// [`crate::InvalidationHandle::invalidate_all`] 表达，语义不再靠猜。
    #[doc(hidden)]
    pub fn drain_external_invalidations(&mut self) -> usize {
        let requests = self.external.drain();
        if requests.is_empty() {
            return 0;
        }
        let mut count = 0;
        let mut whole_window = false;
        let mut moved = false;
        for request in requests {
            count += 1;
            match request {
                crate::invalidate::PendingInvalidation::One(id) => {
                    self.cache.mark_dirty(&id);
                    self.invalidate(&id);
                    self.pending_semantic.insert(id);
                    moved = true;
                }
                crate::invalidate::PendingInvalidation::All => whole_window = true,
            }
        }
        if whole_window {
            self.dirty = DirtyRegion::full();
        } else if moved {
            // 让本帧真的重排一次：后台改的是数据，组件只能在 render 阶段读到新值，
            // 而尺寸变化必须经过 arrange 才能反映到矩形上。
            self.layout_requested = true;
        }
        count
    }

    /// 取走"需要重新 layout"的请求（主循环在 layout 之前调用）。
    ///
    /// 返回：`true` = 自上次 take 以来发生过**结构性变化**
    /// （`add_node` / `insert_node` / `remove_node` 成功），本帧需要 layout。
    /// 副作用：清零标志（一次只消费一次）。
    ///
    /// 为什么需要它：主循环只在 `need_layout`（来自 `EventResult::Relayout` 或窗口尺寸
    /// 变化）时调 layout。没有这个标志，Host 在 `command()` 里 `add_node` 之后
    /// 这一帧不会重排——新节点会带着旧矩形被画出来，直到下一次窗口 resize。
    ///
    /// 若响应式失效队列（`Signal` / `State`）里还有待处理项，会先就地 drain：
    /// 这些变化没有经过事件或命令，主循环无法从 `EventResult` 得知需要重排。
    /// drain 会把节点标脏、登记语义检查并置 `layout_requested`，因此这里返回 `true`。
    #[doc(hidden)]
    pub fn take_layout_request(&mut self) -> bool {
        if !self.invalidation_queue.is_empty() {
            self.drain_invalidation();
        }
        std::mem::take(&mut self.layout_requested)
    }

    /// 把 parent 挂到一个新子节点下。返回是否成功。
    ///
    /// 会：调用 `on_mount` → 标记父节点布局失效 → 整窗重绘。
    pub fn add_node(&mut self, parent: &str, child: Box<dyn Widget>) -> bool {
        // 重复 id 会让 find/dispatch_to 命中第一个，必须拒绝而不是静默接受
        if self.subtree_has_id_conflict(child.as_ref()) {
            eprintln!("[y901] add_node: duplicate id `{}` rejected", child.id());
            return false;
        }
        let Some(node) = self.find_mut(parent) else {
            return false;
        };
        let Some(children) = node.children_mut() else {
            return false;
        };
        children.push(child);

        // 新子树整体挂载（订阅 Signal 等），不只是顶层节点
        let invalidation = self.invalidation_queue.clone();
        if let Some(children) = self.find_mut(parent).and_then(|n| n.children_mut()) {
            if let Some(mounted) = children.last_mut() {
                mount_recursive(mounted.as_mut(), &invalidation);
            }
        }

        self.register_new_subtree(parent, true);
        self.cache.mark_dirty(parent);
        self.dirty = DirtyRegion::full();
        self.layout_requested = true;
        true
    }

    /// 给刚挂上的子树分配 generation 并登记待建基线（首帧不 bump）。
    ///
    /// `last = true` 取最后一个子节点（add_node）；否则需要调用方给定索引。
    fn register_new_subtree(&mut self, parent: &str, last: bool) {
        let ids = {
            let Some(node) = self.find(parent) else {
                return;
            };
            let child = if last { node.children().last() } else { None };
            match child {
                Some(c) => collect_ids(c.as_ref()),
                None => return,
            }
        };
        let gen = self.next_generation;
        self.next_generation += 1;
        for id in ids {
            self.generations.insert(id.clone(), gen);
            self.pending_semantic.insert(id);
        }
    }

    /// 在指定位置插入子节点（越界自动 clamp 到末尾）。
    ///
    /// 与 `add_node` 的差别只有位置；生命周期与重建逻辑完全一致。
    pub fn insert_node(&mut self, parent: &str, index: usize, child: Box<dyn Widget>) -> bool {
        if self.subtree_has_id_conflict(child.as_ref()) {
            eprintln!("[y901] insert_node: duplicate id `{}` rejected", child.id());
            return false;
        }
        let Some(node) = self.find_mut(parent) else {
            return false;
        };
        let Some(children) = node.children_mut() else {
            return false;
        };
        let at = index.min(children.len());
        children.insert(at, child);

        let invalidation = self.invalidation_queue.clone();
        if let Some(children) = self.find_mut(parent).and_then(|n| n.children_mut()) {
            if let Some(mounted) = children.get_mut(at) {
                mount_recursive(mounted.as_mut(), &invalidation);
            }
        }

        self.register_new_subtree_at(parent, at);
        self.cache.mark_dirty(parent);
        self.dirty = DirtyRegion::full();
        self.layout_requested = true;
        true
    }

    /// 给插入位置 `at` 上的新子树分配 generation。
    fn register_new_subtree_at(&mut self, parent: &str, at: usize) {
        let ids = {
            let Some(node) = self.find(parent) else {
                return;
            };
            match node.children().get(at) {
                Some(c) => collect_ids(c.as_ref()),
                None => return,
            }
        };
        let gen = self.next_generation;
        self.next_generation += 1;
        for id in ids {
            self.generations.insert(id.clone(), gen);
            self.pending_semantic.insert(id);
        }
    }
    fn subtree_has_id_conflict(&self, node: &dyn Widget) -> bool {
        fn collect_existing(node: &dyn Widget, ids: &mut std::collections::HashSet<String>) {
            ids.insert(node.id().to_string());
            node.for_each_state_child(&mut |child| {
                collect_existing(child, ids);
            });
        }
        fn collect_candidate(
            node: &dyn Widget,
            existing: &std::collections::HashSet<String>,
            candidate: &mut std::collections::HashSet<String>,
        ) -> bool {
            if existing.contains(node.id()) || !candidate.insert(node.id().to_string()) {
                return true;
            }
            let mut conflict = false;
            node.for_each_state_child(&mut |child| {
                if !conflict && collect_candidate(child, existing, candidate) {
                    conflict = true;
                }
            });
            conflict
        }

        let mut existing = std::collections::HashSet::new();
        collect_existing(self.root.as_ref(), &mut existing);
        for popup in &self.popups {
            collect_existing(popup.widget.as_ref(), &mut existing);
        }
        collect_candidate(node, &existing, &mut std::collections::HashSet::new())
    }
    /// 从树上摘掉一个节点（连同子树），返回是否成功。
    ///
    /// 会：调用 `on_unmount`（递归）→ 清理焦点/捕获 → 标记父节点失效。
    /// 把一张纹理排入"下一帧释放"队列。
    ///
    /// 为什么需要公开：卸载路径不只 `remove_node`（整树替换、窗口关闭等），
    /// 而后端取得纹理的时机只在渲染开头。
    pub fn queue_texture_release(&mut self, id: crate::image::TextureId) {
        if id.is_valid() {
            self.pending_texture_releases.push(id);
        }
    }

    /// 移除节点及其子树。返回 `false` 表示根节点或节点不存在。注意：会触发卸载钩子（`release_textures` / `on_unmount`），纹理因此被回收。
    pub fn remove_node(&mut self, id: &str) -> bool {
        if id == self.root.id() {
            return false; // 根节点不可摘
        }
        let Some(path) = self.find_path(id) else {
            return false;
        };
        if path.is_empty() {
            return false;
        }

        let parent_path = path[..path.len() - 1].to_vec();
        let index = path[path.len() - 1];

        let capture_inside = self
            .captures
            .iter()
            .any(|cap| matches!(&cap.owner, CaptureOwner::Main) && cap.path.starts_with(&path));

        let mut removed = {
            let Some(parent) = self.node_at_mut(&parent_path) else {
                return false;
            };
            let Some(children) = parent.children_mut() else {
                return false;
            };
            if index >= children.len() {
                return false;
            }
            children.remove(index)
        };

        // 卸载钩子（整棵被摘掉的子树）
        // 同 id 将来若被复用，不能继承旧实例的哈希快照（否则会假 bump）
        forget_recursive(removed.as_ref(), self);
        if capture_inside {
            let mut lost = Vec::new();
            let mut kept = Vec::with_capacity(self.captures.len());
            for cap in self.captures.drain(..) {
                if matches!(&cap.owner, CaptureOwner::Main) && cap.path.starts_with(&path) {
                    lost.push(cap);
                } else {
                    kept.push(cap);
                }
            }
            self.captures = kept;
            for cap in &lost {
                if let Some(node) = find_in_mut(removed.as_mut(), &cap.target) {
                    node.pointer_capture_lost();
                }
            }
        }
        // 同层删除会让后续兄弟的子索引前移：重算剩余主树捕获的路径，
        // 避免捕获仍指向旧下标而落到邻居身上。
        let capture_count = self.captures.len();
        let mut path_updates = Vec::new();
        for index in 0..capture_count {
            if matches!(self.captures[index].owner, CaptureOwner::Main) {
                let target = self.captures[index].target.clone();
                path_updates.push((index, self.find_path(&target)));
            }
        }
        let mut stale = Vec::new();
        for (index, path) in path_updates.into_iter().rev() {
            match path {
                Some(path) => self.captures[index].path = path,
                None => stale.push(self.captures.remove(index)),
            }
        }
        for cap in &stale {
            self.notify_capture_lost_in(cap);
        }
        let mut releases = Vec::new();
        unmount_recursive(removed, &mut releases);
        self.pending_texture_releases.extend(releases);

        let parent_id = self
            .node_at_ref(&parent_path)
            .map(|n| n.id().to_string())
            .unwrap_or_default();

        // 焦点/捕获若落在被删子树里，就地清空（否则悬空）
        let inside = |p: &Vec<usize>| p.starts_with(&path);
        if self.focus_path.as_ref().map(inside).unwrap_or(false) {
            self.focus = None;
            self.focus_path = None;
        } else if self.focus.is_some() {
            // 同层删节点会让后续兄弟的路径前移；焦点还在树上时立即重算，
            // 避免后续焦点操作继续拿着旧路径指向邻居。
            self.focus_path = self.focus.as_deref().and_then(|id| self.find_path(id));
        }
        if self.hovered.as_deref() == Some(id) {
            self.hovered = None;
        }
        if !self.focus_scopes.is_empty() && self.sync_focus_scopes() {
            self.rebuild_focus_order();
        }

        self.cache.mark_dirty(&parent_id);
        self.dirty = DirtyRegion::full();
        self.layout_requested = true;
        true
    }

    /// 排空响应式失效队列：把这些节点标脏并重算布局。
    pub fn drain_invalidation(&mut self) -> usize {
        let ids = self.invalidation_queue.drain();
        if ids.is_empty() {
            return 0;
        }
        let mut need_full = false;
        for id in &ids {
            self.cache.mark_dirty(id);
            match self.nodes.get(&crate::layout::id_key(id)).map(|d| d.rect) {
                // 局部标脏：只加该节点的矩形。
                // 之前这里无条件 `dirty = full()`，把"响应式更新"变成了"整窗重绘"——
                // 那是为了兼容"变值可能带来重排"的保守做法。
                // 重排场景不需要它：布局阶段的 `mark_moved` 会把新旧矩形都并进脏区。
                Some(r) if !r.is_empty() => self.add_dirty_rect(r),
                // 拿不到矩形（尚未布局 / 已删除）：只能整窗
                _ => need_full = true,
            }
            // Signal 驱动的变化不经 dispatch，必须在这里登记语义检查
            self.pending_semantic.insert(id.clone());
        }
        if need_full {
            self.dirty = DirtyRegion::full();
        }
        // Signal/State 变化不经过 dispatch/command，不会自然得到 EventResult::Relayout；
        // 必须显式请求本帧重排，否则尺寸变化要等到下一次偶然重绘才会反映。
        self.layout_requested = true;
        ids.len()
    }

    // ---------- 语义 revision（方案 1'） ----------

    /// 节点对外部工具的"有效版本"：组件自己的 revision + 框架计数器。
    ///
    /// 输入：节点 id。失败：id 不存在时返回 0（不 panic）。
    ///
    /// **注意复杂度**：内部调 `find(id)`，是 O(n)。不要在遍历中对每个节点调用，
    /// 那会退化成 O(n²)；遍历场景请用 [`UiTree::rev_snapshot`]。
    pub fn effective_revision(&self, id: &str) -> u64 {
        let own = self.find(id).map(|n| n.revision()).unwrap_or(0);
        own + self.rev.get(id).copied().unwrap_or(0)
    }

    /// 一次遍历构建 `id -> effective_revision` 快照，**总成本 O(n)**。
    ///
    /// 用于网关输出整棵树（`public_tree` / `query_result`）：
    /// 这些路径要对每个节点取有效 revision，逐个调 `effective_revision` 就是 O(n²)。
    ///
    /// 失败：无（空树返回空 map）。
    pub fn rev_snapshot(&self) -> HashMap<String, u64> {
        fn walk(
            node: &dyn Widget,
            counters: &HashMap<String, u64>,
            out: &mut HashMap<String, u64>,
        ) {
            if !node_is_visible(node) {
                return;
            }
            let id = node.id();
            // 多数静态界面没有框架侧 revision 覆盖；跳过每节点的哈希查询。
            let effective = if counters.is_empty() {
                node.revision()
            } else {
                node.revision() + counters.get(id).copied().unwrap_or(0)
            };
            out.insert(id.to_string(), effective);
            for child in node.children() {
                walk(child.as_ref(), counters, out);
            }
        }

        // 节点索引在挂载时已维护完整计数；预分配避免 10k 节点快照反复扩容。
        let mut out = HashMap::with_capacity(self.nodes.len());
        walk(self.root.as_ref(), &self.rev, &mut out);
        out
    }

    /// 检查待定节点的语义面是否变化，变化则 bump。
    ///
    /// 幂等：没有待定节点时立即返回。失败：id 已不在树上时跳过。
    pub fn refresh_semantics(&mut self) {
        if self.pending_semantic.is_empty() {
            return;
        }
        let mut queue: Vec<String> = self.pending_semantic.drain().collect();
        let mut queued: HashSet<String> = queue.iter().cloned().collect();
        while let Some(id) = queue.pop() {
            queued.remove(&id);
            // 先结束不可变借用，再写 map。有效语义必须包含祖先装饰，否则
            // FormField 等包装控件改了标签/错误后，子目标的 revision 不会变化。
            let Some((hash, gen)) = self.find_any_with_ancestors(&id).map(|(node, ancestors)| {
                let focused = self.focus.as_deref() == Some(id.as_str());
                (
                    semantic_hash(node, &ancestors, focused),
                    self.generations.get(&id).copied().unwrap_or(0),
                )
            }) else {
                continue;
            };
            let changed = match self.last_semantic.get(&id).copied() {
                // 同一实例、语义面变了 → bump
                Some((g, h)) if g == gen && h != hash => {
                    self.last_semantic.insert(id.clone(), (gen, hash));
                    *self.rev.entry(id.clone()).or_insert(0) += 1;
                    true
                }
                // 同一实例、语义面未变 → 什么都不做（hover 走这条）
                Some((g, _)) if g == gen => false,
                // 新实例（generation 不同）或无记录 → 只记基线，不 bump
                _ => {
                    self.last_semantic.insert(id.clone(), (gen, hash));
                    false
                }
            };
            if changed {
                // 语义变化的祖先可能改变它对后代的装饰；即使后代早先已经在
                // 本帧队列里检查过，也必须用新装饰再比较一次。
                let descendants = self
                    .find_any(&id)
                    .map(|node| {
                        let mut ids = collect_ids(node);
                        if !ids.is_empty() {
                            ids.remove(0);
                        }
                        ids
                    })
                    .unwrap_or_default();
                for child in descendants {
                    if queued.insert(child.clone()) {
                        queue.push(child);
                    }
                }
            }
        }
    }

    /// 取走组件请求的 IME 候选窗位置（应用层每帧调用一次）。
    pub fn take_pending_ime(&mut self) -> Option<Pos> {
        self.pending_ime_owner = None;
        self.pending_ime.take()
    }

    /// 当前焦点控件按插入符计算的 IME 锚点（不消费显式 pending）。
    ///
    /// 这是给"TSF 输入法不发送组合串"准备的持续回退；`take_pending_ime`
    /// 仍保持"只有组件显式请求才返回、取走即清空"的旧契约。
    pub fn focused_ime_anchor(&self) -> Option<Pos> {
        let path = self.focus_path.as_ref()?;
        self.node_at_ref(path)
            .and_then(|widget| widget.ime_anchor())
    }

    /// 当前焦点控件按插入符计算的完整 IME 矩形（不消费显式 pending）。
    ///
    /// 没有布局或控件未提供矩形时返回 `None`，不把
    /// [`UiTree::focused_ime_anchor`] 的点坐标伪造成有高度的矩形。
    pub fn focused_ime_caret_rect(&self) -> Option<Rect> {
        let path = self.focus_path.as_ref()?;
        self.node_at_ref(path)
            .and_then(|widget| widget.ime_caret_rect())
    }

    /// 当前焦点控件提供给平台 IME 的有界 surrounding-text 只读快照。
    ///
    /// 非文本控件、密码/禁用态、活动组合态或无法构成安全窗口时返回 `None`；
    /// 调用方不得把 `None` 解释为空文档，也不得自行拼接或猜测文本。
    pub fn focused_ime_text_store_snapshot(
        &self,
        capabilities: TextStoreCapabilities,
    ) -> Option<TextStoreSnapshot> {
        let path = self.focus_path.as_ref()?;
        self.node_at_ref(path)
            .and_then(|widget| widget.ime_text_store_snapshot(capabilities))
    }

    /// Tab 遍历：把焦点移动 `delta` 个可聚焦节点。
    ///
    /// `tab_wrap` 为 `true`（默认）时在边界回绕；`false` 时到边界返回 `false`。
    pub fn focus_next(&mut self, delta: i32) -> bool {
        let cur = self
            .focus_path
            .as_ref()
            .and_then(|p| self.focus_order.iter().position(|q| q == p));
        let Some(next) = Self::stepped_index(self.focus_order.len(), cur, delta, self.tab_wrap)
        else {
            return false;
        };

        let path = self.focus_order[next].clone();
        let Some(id) = self.node_at_ref(&path).map(|n| n.id().to_string()) else {
            return false;
        };
        self.set_focus_with_source(Some(id), FocusSource::Keyboard)
            .is_ok()
    }

    /// Shift+Tab 遍历；等价于 [`Self::focus_next`]`(-1)`。
    pub fn focus_prev(&mut self) -> bool {
        self.focus_next(-1)
    }

    /// 设置 Tab 到边界时是否回绕。默认 `true`。
    pub fn set_tab_wrap(&mut self, wrap: bool) {
        self.tab_wrap = wrap;
    }

    fn stepped_index(len: usize, current: Option<usize>, delta: i32, wrap: bool) -> Option<usize> {
        if len == 0 {
            return None;
        }
        match current {
            Some(index) => {
                let target = index as i64 + delta as i64;
                if wrap {
                    Some(target.rem_euclid(len as i64) as usize)
                } else {
                    (0..len as i64).contains(&target).then_some(target as usize)
                }
            }
            None => Some(if delta >= 0 { 0 } else { len - 1 }),
        }
    }

    fn projected_index(len: usize, current: Option<usize>, steps: i64) -> Option<usize> {
        if len == 0 || steps == 0 {
            return None;
        }
        match current {
            Some(index) => {
                let target = index as i64 + steps;
                (0..len as i64).contains(&target).then_some(target as usize)
            }
            None => Some(if steps > 0 { 0 } else { len - 1 }),
        }
    }

    /// 同步判定一次 Tab 的框架路由。
    ///
    /// `pending_steps` 是本次事件前已排队、尚未 dispatch 的净 Tab 步数：
    /// `+1` 表示一次 Tab，`-1` 表示一次 Shift+Tab；本次方向再由 `shift` 叠加。
    pub fn tab_route(&self, shift: bool, ctrl: bool, pending_steps: i32) -> TabRoute {
        let trapped =
            self.active_focus_scope_path().is_some() || self.top_modal_popup_index().is_some();
        if trapped && !ctrl {
            return TabRoute::Traverse;
        }
        if !ctrl
            && self
                .focus
                .as_deref()
                .and_then(|id| self.find_any(id))
                .is_some_and(|node| node.wants_tab())
        {
            return TabRoute::Widget;
        }

        let steps = pending_steps as i64 + if shift { -1 } else { 1 };
        if self.tab_target_differs(steps) {
            TabRoute::Traverse
        } else {
            TabRoute::Leave
        }
    }

    fn tab_target_differs(&self, steps: i64) -> bool {
        let popup_index = self.top_modal_popup_index().or_else(|| {
            self.focus
                .as_deref()
                .and_then(|id| self.open_popup_index_of(id))
        });
        if let Some(index) = popup_index {
            let ids = Self::popup_focus_ids(&self.popups[index]);
            let current = self
                .focus
                .as_deref()
                .and_then(|focus| ids.iter().position(|id| id == focus));
            let Some(target) = Self::projected_index(ids.len(), current, steps) else {
                return false;
            };
            return current.is_some()
                || self.focus.as_deref() != ids.get(target).map(String::as_str);
        }

        let current = self
            .focus_path
            .as_ref()
            .and_then(|path| self.focus_order.iter().position(|order| order == path));
        let Some(target) = Self::projected_index(self.focus_order.len(), current, steps) else {
            return false;
        };
        if current.is_some() {
            return true;
        }
        self.node_at_ref(&self.focus_order[target])
            .map(|node| node.id())
            != self.focus.as_deref()
    }

    /// Web 后端同步判定一次 Tab 是否应由 UiTree 消费。
    ///
    /// true = 后端必须 preventDefault 并把事件送进树；
    /// false = 后端必须放行浏览器默认 Tab（离开 canvas），且不得派发。
    pub fn tab_consumed(&self, shift: bool, ctrl: bool) -> bool {
        self.tab_route(shift, ctrl, 0) != TabRoute::Leave
    }

    /// 当前 Tab 顺序（测试 / 调试用）。
    pub fn focus_order_len(&self) -> usize {
        self.focus_order.len()
    }

    // ---------- 语义订阅（RPC 增量推送） ----------

    /// 订阅某个节点的状态变化。
    pub fn subscribe(&mut self, id: &str, interval: std::time::Duration) -> bool {
        let Some((role, rev, sem)) = self.subscription_snapshot(id) else {
            return false;
        };

        if let Some(sub) = self.subscriptions.iter_mut().find(|s| s.id == id) {
            sub.role = role;
            sub.rev = rev;
            sub.last_sem = sem;
            sub.interval = interval;
            sub.next_due = Instant::now() + interval;
            return true;
        }

        self.subscriptions.push(Subscription {
            id: id.to_string(),
            role,
            rev,
            last_sem: sem,
            interval,
            next_due: Instant::now() + interval,
        });
        true
    }

    /// 取订阅所需的原子快照：角色、指纹，以及注入了框架焦点的语义。
    fn subscription_snapshot(&self, id: &str) -> Option<(Role, u64, crate::widget::Semantics)> {
        let (node, ancestors) = self.find_any_with_ancestors(id)?;
        let role = node.role();
        let mut sem = decorate_semantics(node.id(), node.semantics(), &ancestors);
        sem.focused = self.focus.as_deref() == Some(id);
        let rev = fingerprint(node, role, &sem);
        Some((role, rev, sem))
    }

    /// 取消订阅某个节点的 `state_changed` 推送。
    ///
    /// 返回：**之前是否存在**该订阅（`false` 表示本来就没订阅，幂等）。
    /// 失败：无；对不存在的 id 也返回 `false` 而不是错误。
    pub fn unsubscribe(&mut self, id: &str) -> bool {
        let before = self.subscriptions.len();
        self.subscriptions.retain(|s| s.id != id);
        self.subscriptions.len() != before
    }

    /// 当前活跃的订阅数（诊断用）。
    ///
    /// 只读。订阅在 `remove_node` 删除目标节点时**不会立即**清理；
    /// 它们会在**下一次 `poll_subscriptions`** 被剔除（懒清理）。
    /// 因此在两次 poll 之间，本计数可能短暂包含已失效的条目。
    pub fn subscription_count(&self) -> usize {
        self.subscriptions.len()
    }

    /// 收集到期的状态变化，产出 `state_changed` 事件（**差分 + 节流**）。
    ///
    /// - 差分：`patch` 只包含变化的字段；
    /// - 节流：每个订阅有 `interval`，到期才检查一次，窗口内的多次变化合并成一次。
    pub fn poll_subscriptions(&mut self, now: Instant) -> Vec<crate::json::Json> {
        use crate::json::Json;

        // **懒清理**：先剔除"目标节点已不存在"的订阅。
        //
        // 为何在这里而不是 `remove_node`：`remove_node` 碎树时只知道"被挂掉的子树根"，
        // 而订阅的 key 是**节点 id**（任意层级）—— 要在那里清就得再遍历一次子树。
        // 而 `poll_subscriptions` 本来就要逐个查节点，顺带判存在性**零额外遍历**。
        //
        // 为何用 `mem::take`：`retain` 的闭包需要 `&self`，而字段又要 `&mut`。
        // 先把 Vec 整个取出（`Vec` 只是移走指针，零成本），筛完放回。
        let subs = std::mem::take(&mut self.subscriptions);
        let mut alive = Vec::with_capacity(subs.len());
        let mut dropped = 0usize;
        for sub in subs {
            // **用 `find_path` 而不是 `find`**：`find` 走的是"上次 layout 建立"的节点索引，
            // 而 `remove_node` 只把节点从父节点摘掉、并不立即重建索引 ——
            // 于是"已删节点"仍会被 `find` 找到，订阅永远清不掉（实测）。
            // `find_path` 直接遍历**活的控件树**，是"节点此刻是否存在"的可靠判据。
            // 订阅跟随挂载实例而不是可见性：暂时隐藏的节点仍可能重新显示，
            // 不能因为这一帧不可见就把订阅永久删掉。
            if self.find_path(&sub.id).is_some() || self.popup_index_of(&sub.id).is_some() {
                alive.push(sub);
            } else {
                dropped += 1;
            }
        }
        self.subscriptions = alive;
        if dropped > 0 && std::env::var_os("Y901_SUB_TRACE").is_some() {
            eprintln!("[y901] 清理了 {dropped} 条已失效订阅");
        }

        let mut out = Vec::new();
        let ids: Vec<String> = self.subscriptions.iter().map(|s| s.id.clone()).collect();

        for id in ids {
            // 先取出到期信息，避免同时持有 &mut subscriptions 和 &self
            let due = match self.subscriptions.iter().find(|s| s.id == id) {
                Some(sub) => sub.next_due,
                None => continue,
            };
            if now < due {
                continue;
            }

            let Some((role, rev, sem)) = self.subscription_snapshot(&id) else {
                continue;
            };
            let (last_role, last_rev, last_sem, interval) =
                match self.subscriptions.iter().find(|s| s.id == id) {
                    Some(sub) => (sub.role, sub.rev, sub.last_sem.clone(), sub.interval),
                    None => continue,
                };

            // 语义面没变：只顺延下次检查时间
            if rev == last_rev {
                if let Some(sub) = self.subscriptions.iter_mut().find(|s| s.id == id) {
                    sub.next_due = now + interval;
                }
                continue;
            }

            let patch = semantic_patch(last_role, &last_sem, role, &sem);

            if let Some(sub) = self.subscriptions.iter_mut().find(|s| s.id == id) {
                sub.role = role;
                sub.rev = rev;
                sub.last_sem = sem;
                sub.next_due = now + interval;
            }

            if patch_is_empty(&patch) {
                continue;
            }

            out.push(
                Json::obj()
                    .set("event", "state_changed")
                    .set("id", id.as_str())
                    .set("rev", rev)
                    .set("patch", patch),
            );
        }

        out
    }
    /// 当前焦点不在最内层作用域（Modal 或显式焦点作用域）内时，自动聚焦
    /// 作用域中的第一个可聚焦节点。
    fn enforce_focus_scope(&mut self) {
        if self.focus_is_popup_owned() {
            return;
        }
        let Some(scope) = self.active_focus_scope_path() else {
            return;
        };
        let inside = self
            .focus_path
            .as_ref()
            .map(|p| p.starts_with(&scope))
            .unwrap_or(false);
        if inside {
            return;
        }

        if let Some(path) = self.first_focusable_in(&scope, true) {
            if let Some(id) = self.node_at_ref(&path).map(|n| n.id().to_string()) {
                let _ = self.set_focus(Some(id));
            }
        }
    }

    /// 当前焦点是否属于任一浮层（含等待拆除的关闭浮层）。
    ///
    /// 浮层有独立焦点规则；主树作用域校正不得把焦点从浮层抢回背景。
    fn focus_is_popup_owned(&self) -> bool {
        self.focus
            .as_deref()
            .is_some_and(|id| self.popup_index_of(id).is_some())
    }

    /// 在 `scope` 子树里找第一个 `focusable()` 的节点路径。
    fn first_focusable_in(&self, scope: &[usize], use_scope: bool) -> Option<Vec<usize>> {
        fn walk(
            node: &dyn Widget,
            path: &mut Vec<usize>,
            disabled_ancestor: bool,
        ) -> Option<Vec<usize>> {
            if !node_is_visible(node) {
                return None;
            }
            let disabled = disabled_ancestor || node.is_disabled();
            if !disabled && node.focusable() {
                return Some(path.clone());
            }
            for (i, child) in node.children().iter().enumerate() {
                path.push(i);
                if let Some(found) = walk(child.as_ref(), path, disabled) {
                    return Some(found);
                }
                path.pop();
            }
            None
        }

        let start = self.node_at_ref(scope)?;
        let mut path = if use_scope {
            scope.to_vec()
        } else {
            Vec::new()
        };
        walk(start, &mut path, false)
    }
    /// 整树布局。
    ///
    /// 约束与所有节点的 `layout_version` 都没变时，这次调用是 O(1)：
    /// 直接返回，不进入任何 `measure`。
    /// **清空布局缓存**（尺寸记忆化）。
    ///
    /// 何时需要：**度量来源变了但视口没变** —— 典型场景是热换字体（`SoftBackend::set_font` 之后
    /// 行高/字宽全变）。`layout()` 只在视口变化时才 `mark_dirty`，于是换字体后重排会命中旧缓存，
    /// 结果就是"布局按旧度量、绘制按新度量"→ 表头错位、标签与输入框重叠。
    pub fn clear_layout_cache(&mut self) {
        self.cache.clear();
    }

    /// 重新布局（视口/度量变化后调用）。
    pub fn layout(&mut self, viewport: Size, metrics: &dyn TextMetrics) {
        // **DPI 缩放源头**：事件分发时拿不到 `metrics`，所以在这里存下。
        self.scale = metrics.scale();
        // **树级墨迹边距**（兜底）：按默认 16px 样式算一次，供没有节点上下文的
        // 脏区路径使用。算法与 per-node 共用 `ink_margin_for()`，避免两份实现分叉。
        //
        // 它的**局限**（本轮修复）：24/32/48px 文本的真实溢出是 6.95/9.27/13.90px，
        // 而这里只有 4.63px；所以有 id 的标脏一律走 `node_ink_margin`。
        self.ink_margin = crate::widget::ink_margin_for(metrics, &crate::TextStyle::default());
        // 响应式：Signal 变过的节点先标脏，再进布局
        self.drain_invalidation();
        // 本次 layout 立即满足刚 drain 出来的重排请求；若后续帧还有新变化，
        // 队列会再次置位（见 `drain_invalidation` / `take_layout_request`）。
        self.layout_requested = false;
        // Signal 与 dispatch 触及的节点在此统一比对语义面（方案 1'，一帧一次）
        self.refresh_semantics();
        // **容差比较**：视口尺寸只要没真正变化就不算变化。
        //
        // 浏览器侧的 `clientWidth/Height` 会返回带小数的值，而 canvas 的背存储尺寸取整后可能
        // 在两个相邻整数之间来回跳（比如 599.6/600.4 → 599/600）；一旦被当成"视口变化"，
        // 就会 `DirtyRegion::full()` → 整窗重绘 + 整帧上传，而画面其实几乎没变。
        // 容差 0.5px：小于半个物理像素的变化在任何显示器上都不可见。
        let viewport_changed = (self.viewport.w - viewport.w).abs() > 0.5
            || (self.viewport.h - viewport.h).abs() > 0.5;
        if viewport_changed {
            self.cache.mark_dirty(self.root.id());
            self.dirty = DirtyRegion::full();
        }
        // **度量身份也是布局输入**：DPI 缩放或字体代次变化时，即使视口尺寸
        // 完全不变，旧尺寸/旧行盒也不能继续命中。整树标脏并整窗重绘。
        let metric_identity = crate::layout::MetricIdentity::from_metrics(metrics);
        if self.layout_metric_identity != Some(metric_identity) {
            self.cache.mark_all_dirty();
            self.dirty = DirtyRegion::full();
            self.layout_metric_identity = Some(metric_identity);
        }
        self.viewport = viewport;
        // 布局前后的 rect 对比：控件收缩/内容变短时，**旧 rect 也要重绘**，
        // 否则旧内容的残影会留在屏幕上（局部重绘下才暴露）。
        //
        // **直接搬走上一轮的 `rects` 索引表**（`u64 → Rect`），而不是再走一遍树、
        // 为每个节点 `id().to_string()` 建快照：那条老路在 11k 节点上每次布局要分配
        // 11k 个 String（实测热布局 573µs，几乎全花在这上面），而索引表本来就是
        // "上一轮每个节点的 rect"，语义等价、零分配。
        //
        // 视口变化时整窗已经是脏的，不需要对比。
        // `node_hint`：`collect_ink_margins` 要用它预留容量。
        // （**不能**在换出 `rects` 之后再读 `self.rects.len()` —— 那时恒为 0，
        // `reserve(0)` 是个静默失效的"优化"。）
        let node_hint = self.nodes.len();
        // **布局期间不动 `rects`**：`layout_tree` 只改各节点自己的 rect 字段，
        // 索引表由末尾的 `rebuild_indices` 整体重建。这样即使 `layout_tree` 或
        // `collect_ink_margins` panic，"上一轮每个节点的 rect" 仍然是完整的 ——
        // 旧实现在这里就把表搬空（`mem::take`），panic 之后 `rect_of()` 全为空、
        // `invalidate(id)` 静默 no-op，下一轮还会把整棵树当成"全新节点"。
        crate::layout::layout_tree(self.root.as_mut(), viewport, metrics, &mut self.cache);
        // per-node 墨迹边距：只有**真的重排**时才重采。
        // 若放在 `is_fresh` 快路径外面，每帧 layout 都会白走一遍全树（O(n)），
        // 与"约束未变时 layout 是 O(1)"的契约冲突。

        // 浮层摆放：先量尺寸（浮层自己决定内容高），再用 `place_popup`
        // 把它放在锚点旁且不超出视口。绘制与命中都用这个 rect。
        let bounds = Rect::new(0.0, 0.0, viewport.w, viewport.h);
        // 位移先收集再标脏：`add_dirty_rect` 要 `&mut self`，与 `popups` 的 `&mut` 冲突。
        let mut moved_popups: Vec<(Rect, f32)> = Vec::new();
        let mut popup_ink_margins: Vec<f32> = Vec::with_capacity(self.popups.len());
        let native_when_clipped = self.popup_hosting == PopupHosting::NativeWhenClipped;
        // 先完成测量与常规摆放，再统一选 native。隐藏或零尺寸层仍可能留在
        // 列表里，但它们不能进入可见层集合或 native 后缀。
        let mut visible_popup_count = 0usize;
        let mut visible_layers: Vec<(usize, Rect, Rect, Rect)> = Vec::new();
        let mut has_visible_modal = false;
        let pending_ime_owner_id = match self.pending_ime_owner.as_ref() {
            Some(PopupFocusOwner::Popup(id)) => Some(id.clone()),
            _ => None,
        };
        let mut pending_ime_owner_rect_before = None;
        for index in 0..self.popups.len() {
            let size = self.popups[index].widget.measure(
                metrics,
                crate::Constraints::loose(viewport),
                &mut self.cache,
            );
            let resolved_anchor = self.popups[index]
                .anchor_binding
                .as_ref()
                .and_then(|binding| {
                    let owner_rect = self.resolve_popup_anchor_owner(&binding.owner, index)?;
                    let anchor = binding.resolve(owner_rect);
                    is_finite_non_empty_rect(anchor).then_some(anchor)
                });
            let popup = &mut self.popups[index];
            if let Some(anchor) = resolved_anchor {
                popup.anchor = anchor;
            }
            let clamped = crate::place_popup(popup.anchor, size, bounds);
            // 用一块远大于视口的虚拟边界求出“自然摆放”位置。它与视口内
            // clamp 结果不同，说明主窗口放不下，才可能需要平台原生表面。
            let virtual_bounds = Rect::new(-1_000_000.0, -1_000_000.0, 2_000_000.0, 2_000_000.0);
            let natural = if native_when_clipped {
                crate::place_popup(popup.anchor, size, virtual_bounds)
            } else {
                clamped
            };
            let old = popup.rect;
            // 默认先在窗口内绘制；最后只有安全且被选中的连续后缀会改回
            // natural 并标记 native。这样失败闭合时不可能留下“主窗口跳过、
            // 平台也不画”的隐形层。
            popup.rect = clamped;
            popup.native = false;
            popup.widget.arrange(clamped, metrics, &mut self.cache);
            if popup_is_visible(popup) && !clamped.is_empty() {
                visible_popup_count += 1;
                has_visible_modal |= popup.modal;
                visible_layers.push((index, old, clamped, natural));
            }
            if pending_ime_owner_id.as_deref() == Some(popup.id.as_str()) {
                pending_ime_owner_rect_before = Some((index, old));
            }
            // 浮层外溢边距（主题投影/模糊 halo）：索引里是上一轮布局的边距，
            // 现场遍历是当前边距，取较大值；与 `mark_moved_map` 对普通节点的
            // `old.ink.max(new_ink)` 口径一致，保证旧位置外溢也被清理。
            let popup_ink = {
                let current = &self.popups[index];
                let old_ink = indexed_subtree_ink_margin(current.widget.as_ref(), &self.nodes)
                    .unwrap_or(self.ink_margin);
                let new_ink =
                    measured_subtree_ink_margin(current.widget.as_ref(), metrics, self.ink_margin);
                old_ink.max(new_ink)
            };
            popup_ink_margins.push(popup_ink);
            // **浮层挪位也要标脏**：锚点移动（滚动、窗口缩放、内容变高）时它会被重新摆放，
            // 而浮层不在树里、`mark_moved_map` 看不到它 —— 不标就会在旧位置留残影。
            if old != clamped {
                moved_popups.push((
                    if old.is_empty() {
                        clamped
                    } else {
                        old.union(clamped)
                    },
                    popup_ink,
                ));
            }
        }

        if native_when_clipped
            && !has_visible_modal
            && visible_popup_count <= MAX_NATIVE_POPUP_LAYERS
        {
            // 从最低的越界可见层开始，把到栈顶的整个连续后缀交给原生表面。
            // 上层即使自身不越界也必须一起进入后缀，避免原生层被后绘制的
            // 窗口内 Overlay 覆盖。
            if let Some(first_native) = visible_layers.iter().position(|layer| layer.2 != layer.3) {
                for &(index, _old, clamped, natural) in visible_layers.iter().skip(first_native) {
                    let popup = &mut self.popups[index];
                    popup.native = true;
                    if popup.rect != natural {
                        popup.rect = natural;
                        popup.widget.arrange(natural, metrics, &mut self.cache);
                    }
                    // 默认摆放循环已经为 old != clamped 的情况合并过旧/夹取
                    // 区域；这里补充 native 选层后从夹取位置移动到自然位置
                    // 的脏区，避免重复标脏。
                    moved_popups.push((clamped.union(natural), popup_ink_margins[index]));
                }
            }
        }
        for (r, margin) in moved_popups {
            self.add_dirty_rect_with_margin(r, margin);
        }
        // popup 隐藏、关闭或矩形变化会让旧候选点失去坐标系。这里在布局后
        // 立即丢弃，避免下一次查询把它按新原点重新换算后“复活”。
        if let Some(owner_id) = pending_ime_owner_id {
            let owner_unchanged = matches!(
                self.pending_ime_owner.as_ref(),
                Some(PopupFocusOwner::Popup(id)) if id == &owner_id
            );
            let stale = pending_ime_owner_rect_before.is_none_or(|(index, old_rect)| {
                self.popups.get(index).is_none_or(|popup| {
                    popup.id.as_str() != owner_id
                        || !popup_is_visible(popup)
                        || popup.rect.is_empty()
                        || popup.rect != old_rect
                })
            });
            if owner_unchanged && stale {
                self.clear_pending_ime();
            }
        }
        let skipped = self.layout_stats().skipped;
        let mut focus_reconciled = false;
        if !skipped {
            // 用**备用缓冲**接住旧的索引表：`swap` 零分配，旧内容仍在 `old` 里，
            // `rebuild_indices` 往（已腾空的）`rects` 写新内容，随后两表对比。
            // 这样"布局前快照"的语义保持不变，而 `rects` 在任何时刻都不会被丢弃。
            let mut old = std::mem::take(&mut self.spare);
            std::mem::swap(&mut old, &mut self.nodes);
            self.rebuild_indices(metrics, node_hint);
            if !viewport_changed {
                // 视口变化时整窗已经是脏的，不需要逐节点对比。
                self.mark_moved_map(&old);
            }
            old.clear();
            self.spare = old; // 归还缓冲（保留容量），下一轮继续用
            self.reconcile_focus_after_structure();
            focus_reconciled = true;
        } else {
            let scopes_changed = if self.focus_scopes.is_empty() {
                false
            } else {
                self.sync_focus_scopes()
            };
            if scopes_changed {
                self.rebuild_focus_order();
            }
            if self.focus.is_some() || !self.pending_focus_blurs.is_empty() || scopes_changed {
                // 布局缓存可能因约束未变而整体跳过，但 DockLayout 等容器可以绕过
                // `remove_node` 直接改 `children()`。此时索引没重建，`focus_path`
                // 仍是旧路径；先按最新结构重算，再走同一套焦点校正。
                self.focus_path = self.focus.as_deref().and_then(|f| self.find_path(f));
                self.reconcile_focus_after_structure();
                focus_reconciled = true;
            }
        }
        if !skipped || focus_reconciled {
            self.enforce_focus_scope();
        }

        // **浮层子树也进 `rects`**（放最后：`rebuild_indices` 会清空整表）。
        //
        // 为什么必须有：`rect_of(id)` 与 `invalidate(id)` 都是查这张表，
        // 浮层不在树里（`paint_order` / `find_path` 走不到），不索引的话
        // "对浮层里的控件 invalidate" 会**静默 no-op** —— 局部重绘下它永远不刷新。
        //
        // 为什么"跳过的布局也要做"：浮层同样在跳过路径里被重新摆放（上面那段循环
        // 是无条件执行的），几何可能已经变了。
        // 只进 `rects`、**不进 `paint_order`**：命中测试与路径重建依赖树路径。
        fn walk_rects(
            node: &dyn Widget,
            metrics: &dyn TextMetrics,
            default_ink: f32,
            out: &mut FastMap<u64, NodeData>,
        ) {
            if !node_is_visible(node) {
                return;
            }
            out.insert(
                crate::layout::key_of(node),
                NodeData {
                    rect: node.rect(),
                    ink: node.ink_overflow(metrics).unwrap_or(default_ink),
                },
            );
            for child in node.children() {
                walk_rects(child.as_ref(), metrics, default_ink, out);
            }
        }
        let ink_default = self.ink_margin;
        for popup in &self.popups {
            walk_rects(popup.widget.as_ref(), metrics, ink_default, &mut self.nodes);
        }
        // 整次布局被跳过时，规范事务要求调用方在结构性修改前已经使缓存失效；
        // 直写 Widget 的逃逸接口属于未定义事务，不能把旧索引当成本轮布局结果。
        #[cfg(debug_assertions)]
        if !skipped {
            self.debug_assert_invariants("layout");
        } else {
            // 即使几何缓存命中，重复 id 也绝不能被旧的干净索引掩盖。
            let mut errors = Vec::new();
            self.debug_verify_identity_invariants(&mut errors);
            if !errors.is_empty() {
                panic!(
                    "UiTree invariant violation during layout: {}",
                    errors.join("; ")
                );
            }
        }
    }

    /// 对比布局前后的 rect：变了就标记 `旧 ∪ 新`（键是缓存键，零字符串哈希）。
    ///
    /// 输入：布局前的 `rects` 索引表（`UiTree::layout` 里 `mem::take` 出来的那份）。
    /// 副作用：往 `dirty` 里加并集矩形。
    /// 为什么是并集：只标新区域会把"原来那块"留在屏幕上（残影）。
    /// 为什么用 `u64` 而不是 id 字符串：字符串版本每次布局都要
    /// `id().to_string()` + 反查 `id_key` 各一遍，11k 节点上是两次全树哈希；
    /// 索引表本来就用 `Widget::cache_key()` 预算好的键。
    fn mark_moved_map(&mut self, before: &FastMap<u64, NodeData>) {
        for (key, old) in before {
            let Some((new_rect, new_ink)) = self.nodes.get(key).map(|d| (d.rect, d.ink)) else {
                // 节点消失了（弹窗关闭、列表删行、子树被隐藏）：
                // **旧矩形必须重绘**，否则原来的内容留在屏幕上（弹窗残影）。
                // 旧节点的墨迹/图层外溢边距同样要保留：否则 blur/shadow halo
                // 超出树级默认边距的部分会残留在屏幕上。
                self.add_dirty_rect_with_margin(old.rect, old.ink);
                continue;
            };
            if new_rect != old.rect {
                // 旧边距可能大于新边距（字号变化、布局收缩）：取较大值，保证
                // 旧位置的外溢与新位置一起进入脏区。
                let margin = old.ink.max(new_ink);
                self.add_dirty_rect_with_margin(old.rect.union(new_rect), margin);
            }
        }
        // **反向**：本轮**新出现**的节点（`before` 里没有它）也要标脏。
        //
        // 旧实现走的是"布局前全树快照"，而快照在 `is_open()` 之前就 push 了自己，
        // 所以"上一轮被关闭、这一轮重新打开的子树"仍然带着旧 rect 参与对比；
        // 换成索引表之后，关闭的子树**根本不在表里**（`rebuild_indices` 跳过它们），
        // 于是这类节点重建后不会被标脏 —— 若它恰好又在关闭期间被重新布局过，
        // 新位置就画不出来（旧位置的内容也不会被擦）。
        //
        // 不能只在节点数变化时检查：同一容器内 A 隐藏、B 显示时节点总数不变，
        // 但新出现的 B 仍必须进入脏区。这里按 key 集合差完整处理新增节点。
        // 先收集再标脏：`add_dirty_rect_for_key` 要 `&mut self`，不能与遍历
        // `self.nodes` 并存。
        let appearing: Vec<(u64, Rect)> = self
            .nodes
            .iter()
            .filter(|(key, _)| !before.contains_key(key))
            .map(|(key, data)| (*key, data.rect))
            .collect();
        for (key, rect) in appearing {
            self.add_dirty_rect_for_key(key, rect);
        }
    }

    /// 布局后重建两套索引：id → rect，以及绘制/命中顺序。
    ///
    /// **同一趟还采集 per-node 墨迹边距**：这三样都需要一次全树前序遍历，
    /// 分成两次（旧实现：`collect_ink_margins` + `rebuild_indices`）等于把
    /// `is_open()` / `children()` / 递归开销做两遍，实测多花 ~90µs。
    fn rebuild_indices(&mut self, metrics: &dyn TextMetrics, node_hint: usize) {
        self.nodes.clear();
        self.nodes.reserve(node_hint);
        self.paint_order.clear();
        self.paint_order.reserve(node_hint);
        self.focus_order.clear();
        self.modal_root = None;

        // 把输出目标打包：既避免过多参数，也明确"它们是一起写的"
        struct Outputs<'a> {
            nodes: &'a mut FastMap<u64, NodeData>,
            order: &'a mut Vec<PaintEntry>,
            focus_order: &'a mut Vec<Vec<usize>>,
            modal_root: &'a mut Option<Vec<usize>>,
            default_ink: f32,
            metrics: &'a dyn TextMetrics,
        }

        /// 前序遍历建索引：关闭的子树整棵跳过；clip 沿祖先累积。
        fn walk(
            node: &dyn Widget,
            path: &mut Vec<usize>,
            parent_entry: Option<usize>,
            inherited_clip: Option<Rect>,
            disabled_ancestor: bool,
            out: &mut Outputs<'_>,
        ) {
            // 关闭的浮层整棵子树都不进索引（不画、不命中、不可聚焦）
            if !node_is_visible(node) {
                return;
            }
            let rect = node.rect();
            // 可见区 = 自身 rect ∩ 所有祖先 clip（滚动容器靠它约束命中与绘制）
            let clip = match (inherited_clip, node.clip()) {
                (Some(a), Some(b)) => Some(a.intersect(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };

            // 统一走 `key_of`：契约（cache_key == id_key(id)）在调试构建里被断言，
            // 这样"某个控件返回自定义键"不会变成"它的矩形永远查不到/永远不被标脏"。
            let key = crate::layout::key_of(node);
            // 墨迹边距：`ink_overflow` 需要 metrics 与节点**当前**字号，
            // 而字号可能刚由 Signal 改过 —— 所以必须在布局之后采（这里正好在之后）。
            let node_ink = node.ink_overflow(out.metrics).unwrap_or(out.default_ink);
            // **矩形与墨迹一次插入**（同一张表，同一趟遍历）
            out.nodes.insert(
                key,
                NodeData {
                    rect,
                    ink: node_ink,
                },
            );
            // 自己在 `order` 里的下标：子节点要用它当 parent
            let me = out.order.len();

            // 模态作用域由 `Widget::is_modal()` 宣言：
            // "画在哪层"与"是否阻塞底层"是两件事，不再混为一谈。
            if node.is_modal() {
                *out.modal_root = Some(path.clone());
            }
            let disabled = disabled_ancestor || node.is_disabled();
            if node.focusable() && !disabled {
                out.focus_order.push(path.clone());
            }

            out.order.push(PaintEntry {
                parent: parent_entry,
                slot: *path.last().unwrap_or(&0),
                rect,
                clip,
                // 祖先累积裁切（不含自己的 clip()）：按索引单独重绘时要复现同样的裁切
                render_clip: inherited_clip,
                ink: node_ink,
            });

            for (i, child) in node.children().iter().enumerate() {
                // **子节点继承的裁切要含"逐子剪裁"**（例如 Grid 的每个格子）。
                //
                // 递归绘制 `render_pass` 里对每个子节点 push 两样东西：
                // 1. 归本节点所有的 `node.clip()`（滚动视口，`clip` 已含）；
                // 2. `node.children_clip(child_rect) ∩ node.rect()`（格子等）。
                // 稠密绘制必须复现同一份累积值，否则"格子外的内容"不会被裁掉
                //（实测：Grid 溢出内容整块画到格子外面，`grid_clip` 用例直接红）。
                let child_rect = child.rect();
                let extra = node.children_clip(child_rect).map(|c| c.intersect(rect));
                let child_inherited = match (clip, extra) {
                    (Some(a), Some(b)) => Some(a.intersect(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                };
                path.push(i);
                walk(
                    child.as_ref(),
                    path,
                    Some(me),
                    child_inherited,
                    disabled,
                    out,
                );
                path.pop();
            }
        }

        let ink_default = self.ink_margin;
        let mut path = Vec::new();
        let mut outputs = Outputs {
            nodes: &mut self.nodes,
            order: &mut self.paint_order,
            focus_order: &mut self.focus_order,
            modal_root: &mut self.modal_root,
            default_ink: ink_default,
            metrics,
        };
        walk(
            self.root.as_ref(),
            &mut path,
            None,
            None,
            false,
            &mut outputs,
        );

        // 作用域根可能因同层增删改了路径，先按稳定 id 重解析并清理失效项。
        self.sync_focus_scopes();
        // 焦点顺序与索引共用同一趟前序遍历；只保留当前最内层作用域内的路径。
        if let Some(scope) = self.active_focus_scope_path() {
            self.focus_order.retain(|path| path.starts_with(&scope));
        }
        // **重解析索引路径缓存**：路径存的是子索引序列，任何同层增删都会让它
        // 指向别的节点（`focus()` / capture 仍报旧 id，事件却发给邻居）。
        // 结构变化必然让布局不再跳过，所以在这里统一重算一次是零额外开销。
        self.focus_path = self.focus.as_deref().and_then(|f| self.find_path(f));
        self.refresh_capture_after_layout();
    }

    /// 结构走查后校正框架焦点。
    ///
    /// 焦点存在的前提是目标仍在活动主树或打开浮层中。DockLayout 等容器会在
    /// 不经过 `remove_node` 的情况下改变 `children()`；若只重算 `focus_path`，
    /// `focus` 会留下一个键盘路由不到的悬空 id，读屏快照也无法发布焦点丢失。
    ///
    /// - 目标仍在树内但已关闭、不可聚焦或被禁用：立即补发 `Focus(false)`，
    ///   再清空焦点；
    /// - 目标已完全离开树（可能由 Dock 暂时持有）：记下 id 与实例代号，
    ///   等它重新挂回时补发失焦，避免控件内部 `focused` 镜像永久为 true；
    /// - 目标重新出现前框架焦点保持 `None`，不会把键盘送进不可见子树。
    fn reconcile_focus_after_structure(&mut self) {
        if let Some(focus) = self.focus.clone() {
            // “路径存在且 open”还不够：DockLayout 隐藏最后一个分隔条后自身会
            // 变成不可聚焦（或被禁用），继续保留焦点会让键盘路由到一个不再
            // 接收焦点的节点。这里与 `set_focus` 使用同一份有效性判定。
            if !self.target_is_focusable(&focus) {
                let main_exists = self.focus_path.is_some();
                let popup_exists = self.popup_index_of(&focus).is_some();
                if main_exists || popup_exists {
                    let _ = self.send_focus_without_followups(&focus, false);
                } else {
                    let generation = self.generations.get(&focus).copied().unwrap_or(0);
                    let already_pending =
                        self.pending_focus_blurs
                            .iter()
                            .any(|(id, pending_generation)| {
                                id == &focus && *pending_generation == generation
                            });
                    if !already_pending {
                        // 同一 id 的新实例必须替换旧实例的待补记录；只按 id
                        // 去重会让 generation 已变化的真实失焦永久丢失。
                        self.pending_focus_blurs.retain(|(id, _)| id != &focus);
                        self.pending_focus_blurs.push((focus.clone(), generation));
                    }
                }
                self.clear_pending_ime();
                self.focus = None;
                self.focus_path = None;
                self.pending_semantic.insert(focus);
                // 焦点是语义树/ARIA 的独立状态，不一定有节点矩形可标脏。
                // 强制一帧，保证平台层发布“当前没有聚焦节点”的新快照。
                self.dirty = DirtyRegion::full();
            }
        }

        // 分离子树重新挂回后，补发它离开活动树时错过的 Focus(false)。
        // 按实例代号校验，避免 id 被新控件复用时误伤新实例。
        let pending = std::mem::take(&mut self.pending_focus_blurs);
        for (id, generation) in pending {
            if self.generations.get(&id).copied().unwrap_or(0) != generation {
                continue;
            }
            let reachable = self.find_path(&id).is_some()
                || self
                    .popup_index_of(&id)
                    .is_some_and(|index| popup_is_visible(&self.popups[index]));
            if reachable {
                if self.focus.as_deref() == Some(id.as_str()) {
                    // 面板在 show 后、下一次 layout 前又被 set_focus 到原目标：
                    // 此时框架焦点已恢复，但控件内部镜像仍停在隐藏前的 true。
                    // 先补一次失焦，再重建聚焦，保证焦点环与键盘门控一致。
                    let _ = self.send_focus_without_followups(&id, false);
                    // 这里只是在补镜像，不是一次新的焦点事务：不能触发
                    // Focus(true) 处理器里的 popup/焦点请求等 follow-up。
                    let _ = self.send_focus_without_followups(&id, true);
                    continue;
                }
                let _ = self.send_focus_without_followups(&id, false);
            } else {
                self.pending_focus_blurs.push((id, generation));
            }
        }
    }

    /// 独立重建焦点顺序；仅用于模态作用域失效时的低频修复路径。
    fn rebuild_focus_order(&mut self) {
        fn walk(
            node: &dyn Widget,
            path: &mut Vec<usize>,
            disabled_ancestor: bool,
            out: &mut Vec<Vec<usize>>,
        ) {
            if !node_is_visible(node) {
                return;
            }
            let disabled = disabled_ancestor || node.is_disabled();
            if node.focusable() && !disabled {
                out.push(path.clone());
            }
            for (i, child) in node.children().iter().enumerate() {
                path.push(i);
                walk(child.as_ref(), path, disabled, out);
                path.pop();
            }
        }

        let mut out: Vec<Vec<usize>> = Vec::new();
        if let Some(scope) = self.active_focus_scope_path() {
            if let Some(node) = self.node_at_ref(&scope) {
                let mut path = scope.clone();
                walk(node, &mut path, false, &mut out);
            }
        } else {
            let mut path = Vec::new();
            walk(self.root.as_ref(), &mut path, false, &mut out);
        }
        self.focus_order = out;
    }

    /// 出图：**单遍遍历**。
    ///
    /// Base 节点边遍历边画；Overlay / Modal 的子树先把路径记下来，
    /// 遍历结束后按层顺序回放。没有浮层时就是一次 O(n) 遍历。
    pub fn render(&mut self, ctx: &mut dyn RenderCtx) {
        // **帧边界先交给后端**：字体图集的 LRU 时钟、上一帧脏区的消费都在这里推进。
        //
        // 放在 `dirty.is_empty()` 早退**之前**：帧号必须按"render 调用次数"单调递增，
        // 若跳过空帧，LRU 的 `cutoff = frame - 512` 就会与真实时间脱节（软渲染路径
        // 曾经完全没有这个入口，见 RENDER-BUG-02 / issue #8）。
        ctx.begin_frame();
        // 卸载时收集到的纹理在这里交给后端。
        //
        // 为什么不在卸载当定就释放：那时手里没有 `RenderCtx`，
        // 而资源属于后端。延迟一帧释放是最小的语义代价。
        if !self.pending_texture_releases.is_empty() {
            let pending = std::mem::take(&mut self.pending_texture_releases);
            for id in pending {
                ctx.release_texture(id);
            }
        }
        // 防御性 guard：脏区为空时不遍历 Widget、不绘制。
        // 这**不决定 Present** —— Present 语义在 `WindowBackend::render`（见 `RenderOutcome`）。
        // 保留此 guard 是为了直接调 `UiTree::render` 的测试与 Canvas 不画空树。
        if self.dirty.is_empty() {
            return;
        }
        // 把本帧动画快照交给后端：控件在 render 里用 `ctx.animation(key)` 取进度。
        // 为什么不给每个控件塞一个 `Animate`：动画是「展示层事实」，控件只该问"我现在该是几"，
        // 不该自己管时间；而这正是控件拿不到 dt 的唯一解法。
        // 悬停快照：控件在 render 里用 `ctx.is_hovered(id)` 判断自己是否被悬停。
        ctx.set_hovered(self.hovered.as_deref());
        let snapshot = crate::animation::AnimSnapshot::new(
            self.animations
                .iter()
                .map(|a| (a.key, a.anim.progress()))
                .collect(),
        );
        ctx.set_animations(&snapshot);
        let dirty = self.dirty.clone();

        // **按脏区剪裁的整树重绘（方案 D）**。
        //
        // 两种情形：
        // - `full`（首帧 / 尺寸变化 / 换字体 / 碎片过多）：一次整树绘制，**不加剪裁**。
        //   这与旧行为**逐像素等价**（hash-gate 的判据）。
        // - 局部脏区：**对每一块脏区各画一遍整树**，并把画面剪到该矩形内。
        //   这样脏区内的像素会被"父背景 → 子 → 文字"完整重写（旧像素也就被覆盖），
        //   而脏区外的像素不受影响 —— 这正是保留缓冲（SoftBackend）需要的语义。
        let paint_all = dirty.is_full();
        let local_rects: Vec<Rect> = if paint_all {
            Vec::new()
        } else {
            dirty.rects().to_vec()
        };

        let draw =
            |this: &mut UiTree, ctx: &mut dyn RenderCtx, paint_all: bool, only: Option<Rect>| {
                // 单遍绘制：**树序就是绘制顺序**（后访问的后画，后画的在上）。
                //
                // 之前有 `Layer::{Base,Overlay,Modal}` + `deferred` 回放：子树先记路径、遍历完
                // 再按层回放。那是"画在上层"的局部手段；现在浯层统一走
                // `UiTree::popups`（树外、最后画），树内只需"父先子后、兄弟按序"。
                match only {
                    // 局部：按索引稠密扫描候选（只画脏区附近）
                    Some(r) => this.render_candidates(ctx, r),
                    // 整帧：整树一次遍历（顺序即绘制顺序）
                    // 整帧：按稠密索引顺序绘制（与递归遍历同序、同裁切，像素一致）
                    None => this.render_full(ctx),
                }
                if !this.popups.is_empty() {
                    let viewport = Rect::new(0.0, 0.0, this.viewport.w, this.viewport.h);
                    ctx.push_clip(viewport);
                    // 模态弹层：先铺一层遮罩（与 Dialog 的 0.55 黑一致）
                    if this.popups.iter().any(|p| p.modal && popup_is_visible(p)) {
                        ctx.fill_rect(viewport, crate::Color::rgba(0.0, 0.0, 0.0, 0.55));
                    }
                    // **popup 也要递归渲染：**原先只调 `popup.widget.render(ctx)`，
                    // 导致 `Flex`/`Grid` 这类"靠子节点绘制"的容器在弹层里
                    // 只有面板尺寸、内容全空（ComboBox 用自绘制的 ComboList 所以没暴露）。
                    // 这里改成与普通树同一套递归入口，并复用一小份缓存。
                    let mut popup_path: Vec<usize> = Vec::new();
                    let mut popup_rects: Vec<Rect> = Vec::new();
                    let mut popup_clips: Vec<Option<Rect>> = Vec::new();
                    for popup in this.popups.iter_mut() {
                        if !popup_is_visible(popup) {
                            continue;
                        }
                        if popup.native {
                            // 原生弹层由平台表面单独绘制；主窗口不能重复画一份。
                            continue;
                        }
                        if popup.rect.is_empty() {
                            continue;
                        }
                        if popup.rect.intersect(viewport).is_empty() && !dirty.is_full() {
                            continue;
                        }
                        // 弹层开启动画：从锚点缩放 + 淡入。
                        //
                        // 为什么"缩放"和"淡入"要同时做：只缩放会让内容瞬间出现（只是变小），
                        // 只淡入则没有"从哪里弹出来"的空间感。两者叠加才是常见弹层观感。
                        let progress = ctx.animation(crate::animation::key_of(popup.id()));
                        if progress < 1.0 {
                            let popup_rect = popup.rect;
                            let anchor = Pos::new(
                                popup_rect.x + popup_rect.w * 0.5,
                                popup_rect.y + popup_rect.h * 0.5,
                            );
                            render_popup_animated(
                                popup.widget.as_mut(),
                                ctx,
                                &dirty,
                                &this.nodes,
                                paint_all,
                                &mut popup_path,
                                &mut popup_rects,
                                &mut popup_clips,
                                viewport,
                                anchor,
                                progress,
                                popup_rect,
                            );
                        } else {
                            popup_path.clear();
                            popup_rects.clear();
                            popup_clips.clear();
                            render_pass(
                                popup.widget.as_mut(),
                                ctx,
                                &dirty,
                                &this.nodes,
                                paint_all,
                                &mut popup_path,
                                &mut popup_rects,
                                &mut popup_clips,
                            );
                        }
                    }
                    ctx.pop_clip();
                }
            };

        if paint_all {
            draw(self, ctx, true, None);
        } else {
            // **局部模式仍保留"脏区剪枝"**：与脏区不相交的子树不遍历。
            //
            // 为何安全：任何子节点的脏区必定被其**祖先的 rect 包含**，
            // 而祖先总会命中 `needs_paint`（矩形相交）并在裁剪区内重画自己的
            // 背景/UI，所以脏区内的像素仍然按完整顺序重写。
            // 保留剪枝可以避免"一个小标脏点 ⇒ 整树遍历"的白费。
            for r in local_rects {
                if r.is_empty() {
                    continue;
                }
                ctx.push_clip(r);
                draw(self, ctx, false, Some(r));
                ctx.pop_clip();
            }
        }

        self.dirty.clear();
    }

    /// 把指定的原生浮层渲染到独立表面。
    ///
    /// 后端负责先建立自己的帧边界（D3D 的 `begin` / Soft 的 `begin_frame`）。
    /// 本方法临时把浮层子树排到目标表面自己的物理像素尺寸
    /// `(0, 0, ctx.size().w, ctx.size().h)`，因此即使弹层拥有独立于主窗口的
    /// DPI/分数缩放，也会按该表面的 `ctx.scale()` 产出完整缓冲。渲染后立即
    /// 恢复原来的主窗口坐标，下一帧的事件命中与语义查询仍使用同一套全局矩形；
    /// 平台只负责把表面局部输入按主窗口坐标系投回。
    ///
    /// 返回：`false` = 浮层不存在、不是原生浮层、弹层矩形或表面尺寸无效。
    pub fn render_native_popup(&mut self, id: &str, ctx: &mut dyn RenderCtx) -> bool {
        self.render_native_popup_impl(id, ctx, None)
    }

    /// 按目标表面度量渲染原生浮层，并在返回前还原主树度量布局。
    ///
    /// 与 [`Self::render_native_popup`] 相比，本方法显式接收主窗口当前使用的
    /// `layout_metrics`。弹层表面拥有独立缩放时，子树会先用 `ctx` 重新测量和
    /// 排版以产出正确分辨率的画面，随后用 `layout_metrics` 恢复主树矩形与
    /// 内部缓存，避免下一帧命中、语义或跳过式布局沿用表面缩放状态。
    ///
    /// 返回：`false` = 浮层不存在、不是原生浮层、弹层矩形或表面尺寸无效。
    #[doc(hidden)]
    pub fn render_native_popup_with_metrics(
        &mut self,
        id: &str,
        ctx: &mut dyn RenderCtx,
        layout_metrics: &dyn TextMetrics,
    ) -> bool {
        self.render_native_popup_impl(id, ctx, Some(layout_metrics))
    }

    fn render_native_popup_impl(
        &mut self,
        id: &str,
        ctx: &mut dyn RenderCtx,
        layout_metrics: Option<&dyn TextMetrics>,
    ) -> bool {
        let Some(index) = self.popups.iter().position(|p| p.id() == id) else {
            return false;
        };
        if !self.popups[index].native || !popup_is_visible(&self.popups[index]) {
            return false;
        }
        let rect = self.popups[index].rect;
        if rect.is_empty() || rect.w <= 0.0 || rect.h <= 0.0 {
            return false;
        }
        let surface = ctx.size();
        if !surface.w.is_finite() || !surface.h.is_finite() || surface.w <= 0.0 || surface.h <= 0.0
        {
            return false;
        }

        let hovered = self.hovered.clone();
        let progress = ctx.animation(crate::animation::key_of(&self.popups[index].id));
        let snapshot = crate::animation::AnimSnapshot::new(
            self.animations
                .iter()
                .map(|a| (a.key, a.anim.progress()))
                .collect(),
        );
        let local = Rect::new(0.0, 0.0, surface.w, surface.h);
        let viewport = self.viewport;
        let dirty = DirtyRegion::full();
        let nodes = &self.nodes;
        let cache = &mut self.cache;
        let popup = &mut self.popups[index];
        let old = popup.widget.rect();

        popup
            .widget
            .measure(ctx, crate::Constraints::loose(surface), cache);
        popup.widget.arrange(local, ctx, cache);
        ctx.set_hovered(hovered.as_deref());
        ctx.set_animations(&snapshot);
        ctx.push_clip(local);

        let mut path = Vec::new();
        let mut rects = Vec::new();
        let mut clips = Vec::new();
        if progress < 1.0 {
            // 与窗口内 Overlay 保持同一开启动画：在宿主表面整幅范围内用隔离图层
            // 完成组透明度与围绕局部中心的仿射缩放。原生表面只是换了宿主窗口，
            // 不应改变视觉语义；旧后端仍由 helper 回退到变换 + 背景膜。
            let anchor = Pos::new(local.x + local.w * 0.5, local.y + local.h * 0.5);
            render_popup_animated(
                popup.widget.as_mut(),
                ctx,
                &dirty,
                nodes,
                true,
                &mut path,
                &mut rects,
                &mut clips,
                local,
                anchor,
                progress,
                local,
            );
        } else {
            render_pass(
                popup.widget.as_mut(),
                ctx,
                &dirty,
                nodes,
                true,
                &mut path,
                &mut rects,
                &mut clips,
            );
        }

        ctx.pop_clip();
        if let Some(metrics) = layout_metrics {
            popup
                .widget
                .measure(metrics, crate::Constraints::loose(viewport), cache);
            popup.widget.arrange(old, metrics, cache);
        } else {
            popup.widget.arrange(old, ctx, cache);
        }
        true
    }

    /// **按 `paint_order` 做局部重绘**：只渲染与 `rect`（外扩墨迹）相交的节点。
    ///
    /// 为什么不再整树遍历：局部重绘（打字、悬停、滚动）是**每帧**最常走的路径，
    /// 而旧实现"对每一块脏区各画一遍整树"——11k 节点就是 11k 次虚调用 + 逐节点哈希
    /// 查墨迹表，实测单块脏区约 290µs。`paint_order` 里已经有每个节点的
    /// `rect / 祖先裁切 / 墨迹边距`，稠密扫描一遍只需几微秒，再按路径只渲染候选。
    ///
    /// 正确性依赖三条不变量（都有测试守着）：
    /// 1. `paint_order` 是**前序**（= 绘制顺序：父背景先于子、兄弟按树序）；
    /// 2. 每个节点绘制时的裁切 = 祖先累积裁切（`render_clip`），与完整遍历一致；
    /// 3. 候选筛选是**保守**的：可见区（rect ∩ 祖先裁切）外扩墨迹后与脏区相交即入选，
    ///    多选只会在脏区内多画几笔（仍被脏区裁掉），不会漏画。
    ///
    /// 局部重绘本来就把画面剪到脏区，所以"多画"的代价只是脏区内的重复填充。
    /// **整帧按稠密索引绘制**：按 `paint_order` 顺序逐个渲染，不再递归遍历整棵树。
    ///
    /// 为什么等价：`paint_order` 是前序（= 绘制顺序：父背景先于子、兄弟按树序），
    /// 且每条记录都带着该节点绘制时的**祖先累积裁切**（`render_clip`）。递归版做的事
    /// 正是"沿路径逐层 push 祖先 `clip()`、画自己、再 pop"；稠密版一次 push 累积结果，
    /// 对该节点的有效裁切完全相同 ⇒ 像素一致。
    ///
    /// 收益：递归版每层都要走 `is_open()` / `rect()` / `children()` / `needs_paint()`
    /// 等虚调用，且每节点查一次墨迹哈希；稠密版只是数组扫描 + 按 `(parent, slot)` 还原
    /// 路径（复用缓冲，零分配）。
    ///
    /// 整帧重绘也会按后端实际视口做保守剔除：节点绘制区取自己的 `rect ∩ render_clip`
    /// （与递归路径一致，不把只约束子节点的 `clip()` 算到节点自身），再外扩该节点的
    /// 墨迹边距；与视口不相交时才跳过。离屏节点不会重建路径或调用 `Widget::render`，
    /// 但视口内节点仍严格按 `paint_order` 顺序绘制。
    fn render_full(&mut self, ctx: &mut dyn RenderCtx) {
        let size = ctx.size();
        let cull_viewport =
            (size.w.is_finite() && size.h.is_finite() && size.w > 0.0 && size.h > 0.0)
                .then_some(Rect::new(0.0, 0.0, size.w, size.h));
        let count = self.paint_order.len();
        let mut path = std::mem::take(&mut self.path_buf);
        for idx in 0..count {
            let entry = self.paint_order[idx];
            if entry.rect.is_empty() {
                continue;
            }
            if let Some(viewport) = cull_viewport {
                let draw_rect = match entry.render_clip {
                    Some(clip) => entry.rect.intersect(clip),
                    None => entry.rect,
                };
                if draw_rect.is_empty() {
                    continue;
                }
                let margin = if entry.ink.is_finite() && entry.ink > 0.0 {
                    entry.ink
                } else {
                    0.0
                };
                let bounds = Rect::new(
                    draw_rect.x - margin,
                    draw_rect.y - margin,
                    draw_rect.w + 2.0 * margin,
                    draw_rect.h + 2.0 * margin,
                );
                if bounds.intersect(viewport).is_empty() {
                    continue;
                }
            }
            path.clear();
            let mut cur = idx;
            while let Some(parent) = self.paint_order[cur].parent {
                path.push(self.paint_order[cur].slot);
                cur = parent;
            }
            path.reverse();
            if let Some(clip) = entry.render_clip {
                ctx.push_clip(clip);
            }
            if let Some(node) = self.node_at_mut(&path) {
                node.render(ctx);
            }
            if entry.render_clip.is_some() {
                ctx.pop_clip();
            }
        }
        self.path_buf = path;
    }
    fn render_candidates(&mut self, ctx: &mut dyn RenderCtx, rect: Rect) {
        if rect.is_empty() {
            return;
        }
        let count = self.paint_order.len();
        let mut path = std::mem::take(&mut self.path_buf);
        for idx in 0..count {
            let entry = self.paint_order[idx];
            let visible = match entry.clip {
                Some(c) => entry.rect.intersect(c),
                None => entry.rect,
            };
            if visible.is_empty() {
                continue;
            }
            if visible.intersect(rect).is_empty() {
                // 可见区不相交：只有"墨迹压到脏区"才需要画（邻居擦除笔画的问题）
                let m = entry.ink;
                if m <= 0.0 {
                    continue;
                }
                let expanded = Rect::new(
                    visible.x - m,
                    visible.y - m,
                    visible.w + 2.0 * m,
                    visible.h + 2.0 * m,
                );
                if expanded.intersect(rect).is_empty() {
                    continue;
                }
            }
            // 按 `(parent, slot)` 还原路径（复用缓冲，零分配）
            path.clear();
            let mut cur = idx;
            while let Some(parent) = self.paint_order[cur].parent {
                path.push(self.paint_order[cur].slot);
                cur = parent;
            }
            path.reverse();
            if let Some(clip) = entry.render_clip {
                ctx.push_clip(clip);
            }
            if let Some(node) = self.node_at_mut(&path) {
                node.render(ctx);
            }
            if entry.render_clip.is_some() {
                ctx.pop_clip();
            }
        }
        self.path_buf = path;
    }
    /// 当前**仍然有效**的 Modal 作用域（根到 Modal 节点的路径）。
    ///
    /// 已关闭或不再是 Modal 的旧路径视为 `None`，避免把 stale 状态当成键盘陷阱。
    pub fn modal_scope(&self) -> Option<&[usize]> {
        self.live_modal_root()
    }

    fn live_modal_root(&self) -> Option<&[usize]> {
        let scope = self.modal_root.as_deref()?;
        (self.path_is_open(scope) && self.node_at_ref(scope).is_some_and(|node| node.is_modal()))
            .then_some(scope)
    }

    /// 进入一个命名焦点作用域。
    ///
    /// `root_id` 必须位于主树且整条路径处于 open 状态；同名作用域不可重复压栈。
    /// 作用域必须嵌套：若当前已有活动作用域或 Modal，`root_id` 必须位于其内部。
    /// 进入后 Tab 遍历与主树内的 `set_focus` 都被限制在该子树内。若当前主树
    /// 焦点不在作用域内，会移动到作用域内第一个可聚焦节点；没有可聚焦节点时
    /// 清空焦点。焦点属于浮层时不强制迁移，浮层保留自己的焦点规则。
    ///
    /// 进入前的焦点会被保存，[`Self::pop_focus_scope`] 时优先恢复。
    ///
    /// 返回 `false` 表示参数无效或名称重复，树状态保持不变。
    pub fn push_focus_scope(&mut self, name: impl Into<String>, root_id: &str) -> bool {
        let name = name.into();
        if name.is_empty() || self.focus_scopes.iter().any(|scope| scope.name == name) {
            return false;
        }
        let Some(path) = self.find_path(root_id) else {
            return false;
        };
        if !self.path_is_open(&path) {
            return false;
        }
        if let Some(active) = self.active_focus_scope_path() {
            if !path.starts_with(&active) {
                return false;
            }
        }

        let previous_focus = self.focus.clone();
        self.focus_scopes.push(FocusScope {
            name,
            root_id: root_id.to_string(),
            root: path,
            previous_focus,
        });
        self.sync_focus_scopes();
        self.rebuild_focus_order();
        let inside = self
            .focus
            .as_deref()
            .and_then(|id| self.find_path(id))
            .is_some_and(|path| {
                self.active_focus_scope_path()
                    .is_some_and(|scope| path.starts_with(&scope))
            });
        if !inside {
            self.contain_focus_in_active_scope();
        }
        true
    }

    /// 退出最近压入的焦点作用域，返回其名称。
    ///
    /// 优先恢复进入前的焦点；若该焦点已不可聚焦或不在剩余作用域内，则保持
    /// 当前焦点（只要仍被剩余作用域允许），否则拉回剩余作用域中的第一个可聚焦节点。
    pub fn pop_focus_scope(&mut self) -> Option<String> {
        self.sync_focus_scopes();
        let scope = self.focus_scopes.pop()?;
        self.rebuild_focus_order();

        let active = self.active_focus_scope_path();
        let restored = scope.previous_focus.as_deref().is_some_and(|id| {
            let allowed = active.as_ref().is_none_or(|scope| {
                self.find_path(id)
                    .is_some_and(|path| path.starts_with(scope))
            });
            allowed && self.target_is_focusable(id) && self.set_focus(Some(id.to_string())).is_ok()
        });
        if !restored {
            self.contain_focus_in_active_scope();
        }
        Some(scope.name)
    }

    /// 当前最内层有效显式焦点作用域的名称（不含 Modal）。
    pub fn active_focus_scope(&self) -> Option<&str> {
        self.focus_scopes
            .iter()
            .rev()
            .find(|scope| self.resolve_focus_scope_root(scope).is_some())
            .map(|scope| scope.name.as_str())
    }

    /// 当前压栈的焦点作用域数量。
    pub fn focus_scope_depth(&self) -> usize {
        self.focus_scopes.len()
    }

    /// 当前生效的焦点门禁路径：Modal 与显式作用域中更内层的一个。
    fn active_focus_scope_path(&self) -> Option<Vec<usize>> {
        let modal = self.live_modal_root().map(<[usize]>::to_vec);
        let explicit = self
            .focus_scopes
            .iter()
            .rev()
            .find_map(|scope| self.resolve_focus_scope_root(scope));
        match (modal, explicit) {
            (Some(modal), Some(scope)) => {
                // 显式作用域位于 Modal 内部时更严格；否则 Modal 仍拦住外部区域。
                if scope.starts_with(&modal) {
                    Some(scope)
                } else {
                    Some(modal)
                }
            }
            (Some(modal), None) => Some(modal),
            (None, Some(scope)) => Some(scope),
            (None, None) => None,
        }
    }

    fn resolve_focus_scope_root(&self, scope: &FocusScope) -> Option<Vec<usize>> {
        if self
            .node_at_ref(&scope.root)
            .is_some_and(|node| node.id() == scope.root_id)
            && self.path_is_open(&scope.root)
        {
            return Some(scope.root.clone());
        }
        let path = self.find_path(&scope.root_id)?;
        self.path_is_open(&path).then_some(path)
    }

    /// 按 id 重新解析作用域路径，并丢弃根节点已消失或关闭的作用域。
    ///
    /// 返回：栈内容或任一缓存路径发生变化时为 `true`，调用方据此重建焦点顺序。
    fn sync_focus_scopes(&mut self) -> bool {
        let previous = std::mem::take(&mut self.focus_scopes);
        let previous_len = previous.len();
        let mut kept = Vec::with_capacity(previous_len);
        let mut changed = false;
        for mut scope in previous {
            if let Some(path) = self.find_path(&scope.root_id) {
                if self.path_is_open(&path) {
                    if scope.root != path {
                        scope.root = path;
                        changed = true;
                    }
                    kept.push(scope);
                } else {
                    changed = true;
                }
            } else {
                changed = true;
            }
        }
        changed |= kept.len() != previous_len;
        self.focus_scopes = kept;
        changed
    }

    /// 焦点存在但落在当前作用域之外时，把它拉回作用域内；作用域内没有
    /// 可聚焦节点时清空焦点。焦点属于浮层时不介入（浮层有独立焦点规则）。
    fn contain_focus_in_active_scope(&mut self) {
        let Some(scope) = self.active_focus_scope_path() else {
            return;
        };
        if self.focus_is_popup_owned() {
            return;
        }
        let inside = self
            .focus
            .as_deref()
            .and_then(|id| self.find_path(id))
            .is_some_and(|path| path.starts_with(&scope));
        if inside {
            return;
        }
        if let Some(path) = self.first_focusable_in(&scope, true) {
            if let Some(id) = self.node_at_ref(&path).map(|node| node.id().to_string()) {
                let _ = self.set_focus(Some(id));
                return;
            }
        }
        if self.focus.is_some() {
            let _ = self.set_focus(None);
        }
    }

    /// 按 id 取矩形（来自最近一次 layout）。
    pub fn rect_of(&self, id: &str) -> Option<Rect> {
        self.nodes.get(&crate::layout::id_key(id)).map(|d| d.rect)
    }

    /// 命中位置处最内层的非默认光标形状（应用层据此设置系统光标）。
    ///
    /// 语义必须与 `hit_index` 一致，否则光标会指向一个**点不到**的元素：
    /// 1. 关闭节点整棵子树跳过（`paint_order` 在 `rebuild_indices` 时已排除）；
    /// 2. 可见区 = `rect ∩ 累计clip`（`paint_order` 已算好）；
    /// 3. 只沿**命中节点到根**的这条链问光标，深者优先；被遮挡的兄弟不能
    ///    贡献光标（否则顶层控件是箭头时，会显示下面那个点不到的控件的手型）。
    ///
    /// 为什么不再递归全树：旧实现每个 `MouseMove` 都要对整棵树的每个节点做
    /// `is_open` / clip / rect / cursor_at 四次虚调用。现在先用稠密
    /// `paint_order` 做一次命中扫描，再只走 O(depth) 的祖先链；10k 节点树上
    /// 这条路径从约 39µs 降到约 8µs（见 `perf_bench::bench_cursor_and_mousemove_10k`）。
    ///
    /// 返回：命中的非 `Default` 光标；没有候选时返回 `Default`。
    /// 副作用：无。
    pub fn cursor_at(&self, pos: Pos) -> crate::widget::Cursor {
        use crate::widget::Cursor;

        /// 浮层子树内仍递归：浮层不在 `paint_order` 里，且通常只有菜单/对话框
        /// 的几十个节点。按绘制顺序**从后往前**找第一个命中的子树；一旦命中，
        /// 被它遮住的兄弟就不再贡献光标。返回 `None` 表示子树无命中，
        /// `Some(None)` 表示有命中但其链上没有非默认光标。
        fn walk(
            node: &dyn Widget,
            pos: Pos,
            inherited_clip: Option<Rect>,
        ) -> Option<Option<Cursor>> {
            // 1) 关闭节点整棵跳过（与 rebuild_indices 一致）
            if !node_is_visible(node) {
                return None;
            }
            // 2) 可见区检查（与 deepest_at 保持同一套几何语义）
            let rect = node.rect();
            let effective_clip = node_effective_clip(node, inherited_clip);
            let visible = effective_clip.map_or(rect, |clip| rect.intersect(clip));
            if !visible.contains(pos) {
                return None;
            }
            // 3) 后画的子节点优先。找到命中子树后，只有它在链上找不到
            //    非默认光标时才回退到当前节点；更早的兄弟已被遮住，不再询问。
            for child in node.children().iter().rev() {
                let child_clip = child_inherited_clip(node, rect, effective_clip, child.rect());
                if let Some(found) = walk(child.as_ref(), pos, child_clip) {
                    return Some(match found {
                        Some(c) => Some(c),
                        None => {
                            let c = node.cursor_at(pos);
                            (c != Cursor::Default).then_some(c)
                        }
                    });
                }
            }
            // 4) 没有子节点命中：当前节点就是最上层命中点。
            let c = node.cursor_at(pos);
            Some((c != Cursor::Default).then_some(c))
        }

        // **浮层优先**：它与 `hit_test` 必须同一套优先级，否则光标会指向
        // 一个"点不到"的元素（浮层里是 Hand，鼠标却还是箭头）。
        // 必须从浮层**根**开始：`popup_hit` 只返回最深节点，从那里递归
        // 会看不到浮层内的祖先光标。
        if let Some(popup) = self.popup_at(pos) {
            return walk(popup.widget.as_ref(), pos, None)
                .flatten()
                .unwrap_or(Cursor::Default);
        }
        if self.has_modal_popup() {
            // 模态浮层外部：事件被吞，光标保持默认（不暗示可点）。
            return Cursor::Default;
        }
        self.hit_index(pos)
            .map(|idx| self.cursor_on_hit_path(idx, pos))
            .unwrap_or(Cursor::Default)
    }

    /// 沿 `paint_order` 的祖先链取最内层非默认光标。
    ///
    /// `idx` 必须是 `raw_hit_index` 找到的命中下标；调用方负责 Modal 门禁。
    ///
    /// 为什么不用 `path_of()`：光标查询是每个 `MouseMove` 的热路径，即使只
    /// 分配一条深度为 10 的 `Vec`，也会在 8kHz 鼠标采样下变成每秒数万次分配。
    /// 这里用固定栈存放常见深度（32 层），超深树才退回 `path_of()`。
    fn cursor_on_hit_path(&self, target: usize, pos: Pos) -> crate::widget::Cursor {
        use crate::widget::Cursor;

        const STACK: usize = 32;
        let mut slots = [0usize; STACK];
        let mut chain = [0usize; STACK];
        let mut count = 0usize;
        let mut cur = target;
        loop {
            let entry = self.paint_order[cur];
            let Some(parent) = entry.parent else {
                if count >= STACK {
                    return self.cursor_on_hit_path_slow(target, pos);
                }
                chain[count] = cur;
                break;
            };
            if count >= STACK {
                return self.cursor_on_hit_path_slow(target, pos);
            }
            // 只存“当前节点在父中的 slot”；根节点的 slot 无意义，不存。
            slots[count] = entry.slot;
            chain[count] = cur;
            count += 1;
            cur = parent;
        }

        // slots 现在是 target → root 的子索引，反转为 root → target。
        slots[..count].reverse();

        // d = 节点深度（根 = 0，target = count）；先问 target，再逐层向根。
        for d in (0..=count).rev() {
            let entry = self.paint_order[chain[count - d]];
            let visible = match entry.clip {
                Some(c) => entry.rect.intersect(c),
                None => entry.rect,
            };
            if !visible.contains(pos) {
                continue;
            }
            if let Some(node) = self.node_at_ref(&slots[..d]) {
                let c = node.cursor_at(pos);
                if c != Cursor::Default {
                    return c;
                }
            }
        }
        Cursor::Default
    }

    /// 超过固定栈深度的极少数情况：允许分配一条路径，但语义与快路径一致。
    fn cursor_on_hit_path_slow(&self, target: usize, pos: Pos) -> crate::widget::Cursor {
        use crate::widget::Cursor;

        let path = self.path_of(target);
        let mut depth = path.len();
        let mut cur = target;
        loop {
            let entry = self.paint_order[cur];
            let visible = match entry.clip {
                Some(c) => entry.rect.intersect(c),
                None => entry.rect,
            };
            if visible.contains(pos) {
                if let Some(node) = self.node_at_ref(&path[..depth]) {
                    let c = node.cursor_at(pos);
                    if c != Cursor::Default {
                        return c;
                    }
                }
            }
            match entry.parent {
                Some(parent) => {
                    cur = parent;
                    depth = depth.saturating_sub(1);
                }
                None => break,
            }
        }
        Cursor::Default
    }
    /// 选取包含该点的视觉最上层**打开中**浮层。
    ///
    /// 浮层按开启顺序绘制（后开的在**上**），所以从后往前找第一个命中的浮层。
    fn popup_index_at(&self, pos: Pos) -> Option<usize> {
        self.popups
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, popup)| {
                (popup_is_visible(popup) && !popup.rect.is_empty() && popup.rect.contains(pos))
                    .then_some(index)
            })
    }

    /// 选取包含该点的视觉最上层浮层。
    ///
    /// 有打开的模态浮层时，只允许命中该模态；不能命中它下面的普通浮层。
    fn popup_at(&self, pos: Pos) -> Option<&Popup> {
        if let Some(index) = self.top_modal_popup_index() {
            let popup = self.popups.get(index)?;
            return (!popup.rect.is_empty() && popup.rect.contains(pos)).then_some(popup);
        }
        self.popup_index_at(pos)
            .and_then(|index| self.popups.get(index))
    }

    /// **浮层范围内的最深命中**（视觉最上层优先）。
    ///
    /// 为什么不能只查 `paint_order`：浮层**不在普通节点索引里**（它们不参与树的
    /// 布局/裁剪，见 `Popup` 的注释），所以索引里根本看不到它们 —— 那正是
    /// "点菜单项点到背景"的根因。
    fn popup_hit(&self, pos: Pos) -> Option<&dyn Widget> {
        let popup = self.popup_at(pos)?;
        Some(deepest_at(popup.widget.as_ref(), pos).unwrap_or(popup.widget.as_ref()))
    }

    /// 是否有**模态**浮层（有则浮层外的点一律被吞掉）。
    fn has_modal_popup(&self) -> bool {
        self.top_modal_popup_index().is_some()
    }

    /// 命中测试：返回最深的、包含该点的节点 id。
    ///
    /// **浮层优先**：浮层画在树之上，命中必须与视觉一致（PLAN 批次 4）。
    /// 模态浮层存在时，浮层外的点返回 `None`（事件被吞掉，不透传到底层）。
    pub fn hit_test(&self, pos: Pos) -> Option<String> {
        if let Some(node) = self.popup_hit(pos) {
            return Some(node.id().to_string());
        }
        if self.has_modal_popup() {
            return None;
        }
        self.hit_index(pos)
            .and_then(|i| {
                let p = self.path_of(i);
                self.node_at_ref(&p)
            })
            .map(|n| n.id().to_string())
    }

    /// 命中测试（主树路径形式，会分配一次 Vec；供 RPC/测试使用）。
    ///
    /// **只覆盖主树**：浮层不在 `paint_order` 的路径空间里。指针位于浮层上时，
    /// 这里仍会返回背景主树路径；需要与视觉一致的命中结果请用 [`Self::hit_test`]
    /// 或 [`Self::cursor_at`]。模态门禁仍会生效。
    pub fn hit_path(&self, pos: Pos) -> Option<Vec<usize>> {
        self.hit_index(pos).map(|i| self.path_of(i))
    }

    /// 命中测试的**零分配**版本：返回 `paint_order` 的下标。
    ///
    /// 逆序扫描（后画的在上），第一个包含该点的就是目标。
    /// 存在 Modal 时，点在 Modal 子树外 → `None`（事件被吞掉，不穿透）。
    pub fn hit_index(&self, pos: Pos) -> Option<usize> {
        if self.modal_allows(pos) {
            self.raw_hit_index(pos)
        } else {
            None
        }
    }

    /// 当前 Modal 作用域是否允许命中该点。
    ///
    /// 单独拆出来：`MouseMove` 的悬停跟踪与正式派发需要共用同一次
    /// `paint_order` 扫描（布局未变时索引不会变），但 Modal 可能在悬停
    /// Enter/Leave 派发期间开关，因此扫描结果可复用、门禁必须各查一次。
    fn modal_allows(&self, pos: Pos) -> bool {
        // 模态浮层不在主树里，但它同样阻止主树命中；否则背景 pointer
        // capture / hover 会在它下面继续收到位置事件。
        if self.has_modal_popup() {
            return false;
        }
        if let Some(root) = self.modal_root.as_ref() {
            let modal_rect = self
                .node_at_ref(root)
                .map(|n| n.rect())
                .unwrap_or(Rect::ZERO);
            if !modal_rect.contains(pos) {
                return false;
            }
        }
        true
    }

    /// 只做绘制顺序逆扫描，不应用 Modal 门禁。
    fn raw_hit_index(&self, pos: Pos) -> Option<usize> {
        self.paint_order.iter().rposition(|entry| {
            let visible = match entry.clip {
                Some(c) => entry.rect.intersect(c),
                None => entry.rect,
            };
            visible.contains(pos)
        })
    }
    /// 按路径取不可变节点引用（O(depth)，无字符串比较）。
    fn node_at_ref<'a>(&'a self, path: &[usize]) -> Option<&'a dyn Widget> {
        let mut node: &dyn Widget = self.root.as_ref();
        for &idx in path {
            node = node.children().get(idx)?.as_ref();
        }
        Some(node)
    }

    /// 把 `paint_order` 下标还原成树路径，写入调用方提供的复用缓冲。
    ///
    /// 为什么单独拆出来：高频 `MouseMove` 的悬停检查每个事件都要一条路径。
    /// 每次 `Vec::new()` 都是一次堆分配；写入 `UiTree::path_buf` 后，
    /// 只有首次需要扩容，后续事件只覆盖已有容量。
    fn path_of_into(&self, mut idx: usize, slots: &mut Vec<usize>) {
        slots.clear();
        while let Some(parent) = self.paint_order[idx].parent {
            slots.push(self.paint_order[idx].slot);
            idx = parent;
        }
        slots.reverse();
    }

    /// 把 `paint_order` 下标还原成树路径（O(depth)，不引用堆上的路径字段）。
    fn path_of(&self, idx: usize) -> Vec<usize> {
        let mut slots = Vec::new();
        self.path_of_into(idx, &mut slots);
        slots
    }

    /// 把路径末端的节点 id 写进复用缓冲，交给 `EventCtx::target`。
    fn target_buf_for_path(&mut self, path: &[usize]) -> String {
        let mut target = std::mem::take(&mut self.target_buf);
        target.clear();
        if let Some(node) = self.node_at_ref(path) {
            target.push_str(node.id());
        }
        target
    }

    /// 直接把 id 写进复用缓冲（浮层焦点、Focus 事件等不在主树路径上的场景）。
    fn target_buf_for_id(&mut self, id: &str) -> String {
        let mut target = std::mem::take(&mut self.target_buf);
        target.clear();
        target.push_str(id);
        target
    }

    /// 建立事件上下文，并把焦点快照写进复用缓冲。
    fn event_ctx(&mut self) -> EventCtx {
        let focus = self.focus.as_deref().map(|id| {
            let mut buf = self.focus_buf.take().unwrap_or_default();
            buf.clear();
            buf.push_str(id);
            buf
        });
        let mut ctx = EventCtx::new(focus, self.viewport);
        ctx.scale = self.scale;
        ctx.double_click_window = self.double_click_window;
        ctx.focus_visible = self.focus_visible;
        ctx
    }

    /// 建立事件上下文，并写入本次事件的指针身份、设备类型与焦点来源。
    fn event_ctx_for(&mut self, event: &UiEvent) -> EventCtx {
        let mut ctx = self.event_ctx();
        if let Some(pointer) = event.pointer_id() {
            ctx.pointer_id = Some(pointer);
            ctx.pointer_kind = event.pointer_kind().unwrap_or(PointerKind::Mouse);
            ctx.pointer_button =
                pointer_down_parts(event)
                    .map(|(_, button)| button)
                    .or(match event {
                        UiEvent::MouseUp { button, .. } | UiEvent::PointerUp { button, .. } => {
                            Some(*button)
                        }
                        _ => None,
                    });
        }
        ctx.focus_source = match event {
            UiEvent::MouseDown { .. }
            | UiEvent::MouseUp { .. }
            | UiEvent::MouseMove { .. }
            | UiEvent::PointerDown { .. }
            | UiEvent::PointerUp { .. }
            | UiEvent::PointerMove { .. }
            | UiEvent::PointerCancel { .. } => Some(FocusSource::Pointer),
            UiEvent::Key { .. }
            | UiEvent::KeyRepeat { .. }
            | UiEvent::KeyUp { .. }
            | UiEvent::Text(_)
            | UiEvent::Compose(_)
            | UiEvent::ComposeSnapshot(_)
            | UiEvent::DeleteSurroundingText(_)
            | UiEvent::ReplaceTextRange(_) => Some(FocusSource::Keyboard),
            _ => None,
        };
        ctx
    }

    /// 按路径取可变节点引用（O(depth)）。
    fn node_at_mut<'a>(&'a mut self, path: &[usize]) -> Option<&'a mut dyn Widget> {
        let mut node: &mut dyn Widget = self.root.as_mut();
        for &idx in path {
            node = node.children_mut_for_traversal()?.get_mut(idx)?.as_mut();
        }
        Some(node)
    }

    /// 一次遍历求出 id 对应的路径（子索引序列）。
    /// 借出某个节点的可变引用（找不到返回 `false`）。
    ///
    /// 输入：`id`；`f` 拿到 `&mut dyn Widget`（通常再 `as_any_mut().downcast_mut::<T>()`）。
    /// 返回：是否找到该节点。
    /// 用途：应用层改组件状态（关弹窗、设文本）而不必自己遍历树。
    ///
    /// 回调返回后，框架会保守地使该节点的布局缓存及其祖先失效、请求下一次布局、把
    /// 脏区提升为整窗，并登记语义复查；该节点的后代布局缓存也会一并吊销，因为
    /// 回调可以向下转型修改容器内部状态。即使只读也会付出一次重排/重绘成本。
    /// 回调**不得**增删或替换子孙控件、修改自身 id；这些结构性变更必须走
    /// [`UiTree::add_node`] / [`UiTree::insert_node`] / [`UiTree::remove_node`] 或
    /// [`UiTree::replace_root`]，否则会跳过 `on_mount`/`on_unmount` 与 generation
    /// 管理，并可由 [`UiTree::debug_verify_invariants`] 检出索引不一致。调试构建
    /// 会在回调后断言控件 id 与子树结构保持不变。
    pub fn with_node_mut(&mut self, id: &str, f: &mut dyn FnMut(&mut dyn Widget)) -> bool {
        let Some(path) = self.find_path(id) else {
            return false;
        };
        let Some(node) = self.node_at_mut(&path) else {
            return false;
        };
        #[cfg(debug_assertions)]
        let structure_before = debug_widget_structure_snapshot(node);
        f(node);
        #[cfg(debug_assertions)]
        debug_assert!(
            structure_before == debug_widget_structure_snapshot(node),
            "UiTree::with_node_mut callback must not change widget ids or child structure; \
             use add_node/insert_node/remove_node/replace_root instead"
        );
        self.invalidate_after_widget_mutation(id);
        true
    }

    /// 以“仅视觉/语义状态变化”事务修改主树控件。
    ///
    /// 这是 [`Self::with_node_mut`] 的低成本 additive 入口。旧入口继续保留
    /// “布局缓存失效 + 请求重排 + 整窗重绘”的保守兼容语义；当修改只涉及
    /// `selected`、`checked`、悬停/按下外观等不会改变几何的状态时，使用本入口
    /// 可避免整树重排与整窗重绘。
    ///
    /// 调用方契约：
    /// - 回调只能修改 `id` 目标控件自身的视觉/语义状态；不得增删/替换/重排
    ///   子控件、修改 id，或改变 `layout_version`、`is_open`、`visibility`、
    ///   `disabled`、`focusable`、`modal`、`clip` 等布局/索引相关状态；
    /// - 不得扩大 `ink_overflow` 足迹。任何尺寸、布局、裁剪或结构变化都必须
    ///   使用 [`Self::with_node_mut`] 或专用结构接口。
    ///
    /// 返回：主树中不存在该 id 时为 `false`；否则执行回调后返回 `true`。
    ///
    /// 副作用：不使布局缓存失效，也不置位布局请求；若目标当前已布局且可见，
    /// 仅按其矩形与子树索引墨迹边距标脏。目标未布局、不可见或矩形为空时保守
    /// 退化为整窗标脏。目标节点会登记语义复查并立即刷新；可见语义面变化时
    /// `effective_revision` 同步推进。调试构建会在回调后断言结构及布局相关
    /// 状态保持不变，违反契约会 panic。
    pub fn with_node_state_mut(&mut self, id: &str, f: &mut dyn FnMut(&mut dyn Widget)) -> bool {
        let Some(path) = self.find_path(id) else {
            return false;
        };
        let Some(node) = self.node_at_mut(&path) else {
            return false;
        };
        #[cfg(debug_assertions)]
        let transaction_before = debug_widget_transaction_snapshot(node);
        f(node);
        #[cfg(debug_assertions)]
        debug_assert!(
            transaction_before == debug_widget_transaction_snapshot(node),
            "UiTree::with_node_state_mut callback must not change widget ids, child structure, \
             layout version, or layout/index-affecting attributes; use with_node_mut instead"
        );

        let dirty = self
            .nodes
            .get(&crate::layout::id_key(id))
            .copied()
            .filter(|data| !data.rect.is_empty())
            .map(|data| {
                let ink = self
                    .node_at_ref(&path)
                    .and_then(|node| indexed_subtree_ink_margin(node, &self.nodes))
                    .unwrap_or(data.ink);
                (data.rect, ink)
            });
        self.finish_state_only_mutation(id, dirty);
        true
    }

    /// 按 id 求从根到该节点的子索引路径。为什么用路径而不是指针：路径可跨帧保存，且能在重排后重新定位（指针在树变动后会失效）。
    pub fn find_path(&self, id: &str) -> Option<Vec<usize>> {
        fn walk(node: &dyn Widget, target: &str, acc: &mut Vec<usize>) -> bool {
            if node.id() == target {
                return true;
            }
            for (i, child) in node.children().iter().enumerate() {
                acc.push(i);
                if walk(child.as_ref(), target, acc) {
                    return true;
                }
                acc.pop();
            }
            false
        }

        let mut acc = Vec::new();
        if walk(self.root.as_ref(), id, &mut acc) {
            Some(acc)
        } else {
            None
        }
    }

    /// 按 id 查节点（只读）。
    ///
    /// **复杂度 O(n)**：全树前序递归。遍历场景（对每个节点都要查）请改用
    /// `rev_snapshot` 或直接递归 `children()`，否则会退化成 O(n²)。
    ///
    /// 返回：找到的第一个匹配（正常情况下 id 唯一）；找不到返回 `None`。
    pub fn find(&self, id: &str) -> Option<&dyn Widget> {
        find_in(self.root.as_ref(), id)
    }

    /// 按 id 查找主树或已打开浮层中的真实可见控件（只读）。
    ///
    /// 隐藏节点及其隐藏祖先不参与语义读取；原始存在性查询仍应使用
    /// [`Self::find_path`] 或 [`Self::find`]。
    fn find_any(&self, id: &str) -> Option<&dyn Widget> {
        self.find_any_with_ancestors(id).map(|(node, _)| node)
    }

    /// 按 id 查找主树或已打开浮层中的真实可见控件，并返回从根到直接父节点的
    /// 祖先链（不含节点自身）。
    fn find_any_with_ancestors<'a>(
        &'a self,
        id: &str,
    ) -> Option<(&'a dyn Widget, Vec<&'a dyn Widget>)> {
        fn with_ancestors<'a>(
            root: &'a dyn Widget,
            path: &[usize],
        ) -> Option<(&'a dyn Widget, Vec<&'a dyn Widget>)> {
            let mut node = root;
            let mut ancestors = Vec::with_capacity(path.len());
            for &slot in path {
                ancestors.push(node);
                node = node.children().get(slot)?.as_ref();
            }
            Some((node, ancestors))
        }

        if let Some(path) = self.find_path(id) {
            if path_is_open_in(self.root.as_ref(), &path) {
                return with_ancestors(self.root.as_ref(), &path);
            }
        }
        self.popups
            .iter()
            .rev()
            .filter(|popup| popup_is_visible(popup))
            .find_map(|popup| {
                let root = popup.widget.as_ref();
                let path = find_path_in(root, id)?;
                if !path_is_open_in(root, &path) {
                    return None;
                }
                with_ancestors(root, &path)
            })
    }

    /// 按 id 读取节点语义（只读）。
    ///
    /// 与 [`Self::find`] 不同，这里也会搜索浮层内的真实控件；无障碍合成节点
    ///（表格虚拟行、列表虚拟项等）不是真实 widget，因此不在此列。关闭或隐藏
    /// 的节点不在语义范围内，返回 `None`。
    ///
    /// 调试工具用它确认 action 是否由节点显式声明，避免把任意动作名直接投给控件。
    pub fn node_semantics(&self, id: &str) -> Option<Semantics> {
        self.find_any(id).map(|node| node.semantics())
    }

    /// 按 id 查节点（可变）。
    ///
    /// 复杂度与 `find` 相同（O(n)）。**原始可变引用绕过框架的字段修改不会触发重绘、
    /// 重排或索引校正**；组件内部状态请走 `dispatch` 或 [`Self::with_node_mut`]。
    /// 改变子节点结构或 id 会破坏树不变量，调试构建可被
    /// [`Self::debug_verify_invariants`] 检出。
    pub fn find_mut(&mut self, id: &str) -> Option<&mut dyn Widget> {
        find_in_mut(self.root.as_mut(), id)
    }

    /// 平台通知指针捕获已丢失。
    ///
    /// 当操作系统或浏览器收回指针捕获时，后端调用本方法结束树内手势。
    /// 语义固定为：
    ///
    /// - 返回 `true`：原本确有捕获；树内 capture 已清空。
    /// - 返回 `false`：原本没有捕获。
    /// - 捕获目标仍在主树或浮层中时，只调用一次
    ///   [`Widget::pointer_capture_lost`]；目标已经被移除时只清理树状态，
    ///   不回调已不存在的实例。
    ///
    /// 平台丢失还必须结束本次指针手势，因此除 capture 外还会清空
    /// `pointer_button`、`dismiss_guards`，并按现有 MouseMove 路径清理 hover、
    /// 向旧 hover 目标及祖先派发一次 `MouseLeave`。若 capture 已被其他清理
    /// 路径先摘掉、但仍残留按钮或 dismiss 守卫，也会一并收尾；此时返回值仍是
    /// `false`。完全没有手势状态时不做任何事。
    ///
    /// 本方法不改焦点、不要求先布局；后端在平台捕获丢失后调用，重复调用幂等。
    pub fn notify_pointer_capture_lost(&mut self) -> bool {
        let had_capture = !self.captures.is_empty();
        let had_gesture =
            had_capture || self.pointer_button.is_some() || !self.dismiss_guards.is_empty();
        if !had_gesture {
            self.pending_pointer_capture_loss = None;
            return false;
        }
        if had_capture {
            self.clear_pointer_capture_lost();
        }
        self.pointer_button = None;
        self.dismiss_guards.clear();
        self.clear_hover_with_leave();
        had_capture
    }

    /// 平台确认已处理某次 [`PopupPointerOwner::Lost`] 快照。
    ///
    /// 只有 `epoch` 与当前待确认失效捕获完全一致、且树内 capture **仍然失效**
    /// 时才清空 capture 并结束半完成手势。以下情况返回 `false` 且不触碰当前
    /// 手势：
    ///
    /// - epoch 已经过期或从未发布；
    /// - 期间已经开始了一次新的有效捕获（同 id 新手势也不能被旧 Lost 清除）；
    /// - 当前已没有 capture。
    ///
    /// 返回值语义与 [`Self::notify_pointer_capture_lost`] 一致：`true` 表示原本
    /// 确有 capture 并被本次确认清掉。重复确认同一 epoch 是幂等 no-op。
    pub fn acknowledge_pointer_capture_lost(&mut self, epoch: u64) -> bool {
        let matches = self
            .pending_pointer_capture_loss
            .as_ref()
            .is_some_and(|pending| pending.epoch == epoch)
            && self.pointer_capture_loss_epoch() == Some(epoch);
        if !matches {
            return false;
        }
        self.notify_pointer_capture_lost()
    }

    /// 事件入口。
    ///
    /// - **位置类事件**：命中（零分配，拿 paint_order 下标）→ Capture → Target → Bubble。
    /// - **键盘/文本/动作**：只发给焦点节点（单节点 Target）。
    ///
    /// 路径只解析一次，派发沿路径递归一趟，每个节点只访问一次。
    pub fn dispatch(&mut self, event: &UiEvent) -> EventResult {
        self.dispatch_event(event).result
    }

    /// 事件入口：返回处理结果以及本次派发是否取消了默认动作。
    ///
    /// 与 [`Self::dispatch`] 的路由完全一致；额外暴露
    /// [`DispatchOutcome::default_prevented`]，供宿主/平台层决定是否执行
    /// 自身默认动作（例如浏览器滚动、右键菜单）。
    pub fn dispatch_event(&mut self, event: &UiEvent) -> DispatchOutcome {
        self.last_dispatch_default_prevented = false;
        let result = if self.debug_trace.is_none() || !debug_trace_captures(event) {
            self.dispatch_impl(event, None)
        } else {
            let focus_before = self.focus.clone();
            let commands_before = self.pending.len();
            let mut shortcut_dispatch = None;
            self.target_buf.clear();
            let result = self.dispatch_impl(event, Some(&mut shortcut_dispatch));
            self.record_debug_trace(
                event,
                focus_before,
                commands_before,
                result,
                shortcut_dispatch,
            );
            result
        };
        DispatchOutcome {
            result,
            default_prevented: self.last_dispatch_default_prevented,
        }
    }

    fn dispatch_impl(
        &mut self,
        event: &UiEvent,
        shortcut_dispatch: Option<&mut Option<ShortcutDispatch>>,
    ) -> EventResult {
        // `is_open=false` 的浮层可能还没等到显式 close 请求；输入入口先把它
        // 按正常关闭路径拆掉，焦点、capture 与原生表面都不会继续悬挂。
        self.sweep_closed_popups();
        #[cfg(debug_assertions)]
        self.debug_assert_dispatch_invariants("dispatch");

        if let Some(pos) = positional_pos(event) {
            self.pointer_pos = Some(pos);
        }

        // 拖放会话拥有本次指针手势：移动/抬起/Esc/PointerCancel 都先交给
        // 会话处理，避免同时驱动源控件的普通拖拽逻辑与目标协商。
        if self.drag.is_some() {
            if let Some(result) = self.handle_drag_event(event) {
                return result;
            }
        }

        // 新的按下是新手势边界：该指针的旧捕获与上一次点外关闭的 dismiss 守卫
        // 都不能跨过它。抬起与守卫配对时只消费掉，不再命中任何控件。
        match event {
            UiEvent::MouseDown { button, .. } | UiEvent::PointerDown { button, .. } => {
                let pointer = event.pointer_id().unwrap_or(PointerId::MOUSE);
                self.dismiss_guards.retain(|guard| guard.pointer != pointer);
                if pointer == PointerId::MOUSE {
                    self.pointer_button = Some(*button);
                }
                if self.capture_for(pointer).is_some() {
                    self.clear_pointer_capture_lost_for(pointer);
                }
            }
            UiEvent::MouseUp { button, .. } | UiEvent::PointerUp { button, .. } => {
                let pointer = event.pointer_id().unwrap_or(PointerId::MOUSE);
                if self.capture_for(pointer).is_some_and(|cap| {
                    self.capture_is_valid(cap) && !capture_matches_up(cap, *button)
                }) {
                    // 多键同时按下时，另一颗键的抬起不能把当前捕获手势提前
                    // 释放或改写成捕获目标不认识的手势边界。
                    return EventResult::Handled;
                }
                if pointer == PointerId::MOUSE {
                    self.pointer_button = Some(*button);
                }
                if let Some(index) = self
                    .dismiss_guards
                    .iter()
                    .position(|guard| guard.pointer == pointer && guard.button == *button)
                {
                    self.dismiss_guards.remove(index);
                    self.clear_pointer_capture_for(pointer);
                    if pointer == PointerId::MOUSE {
                        self.pointer_button = None;
                    }
                    return EventResult::Handled;
                }
            }
            _ => {}
        }
        if let UiEvent::PointerCancel { pointer, kind, pos } = event {
            return self.handle_pointer_cancel(*pointer, *kind, *pos);
        }

        // 模态浮层存在时：**键盘事件只走浮层**。
        //   - Tab / Shift+Tab → 在浮层内循环（不能逃到底层）；
        //   - Escape → 关闭浮层（并恢复焦点）；
        //   - 其它键盘/文本 → 只在焦点属于浮层时派发。
        let top_modal = self.top_modal_popup_index();
        if top_modal.is_some() {
            match event {
                UiEvent::Key {
                    key: crate::event::Key::Tab,
                    modifiers,
                }
                | UiEvent::KeyRepeat {
                    key: crate::event::Key::Tab,
                    modifiers,
                } => {
                    let delta = if modifiers.shift { -1 } else { 1 };
                    let moved = self.focus_next_in_modal(delta);
                    return if moved {
                        EventResult::Redraw
                    } else {
                        EventResult::Handled
                    };
                }
                UiEvent::Key {
                    key: crate::event::Key::Escape,
                    ..
                } => {
                    self.close_all_popups();
                    return EventResult::Handled;
                }
                UiEvent::Key { .. }
                | UiEvent::KeyRepeat { .. }
                | UiEvent::KeyUp { .. }
                | UiEvent::Text(_)
                | UiEvent::Compose(_)
                | UiEvent::ComposeSnapshot(_)
                | UiEvent::DeleteSurroundingText(_)
                | UiEvent::ReplaceTextRange(_) => {
                    let in_popup = self
                        .focus
                        .as_deref()
                        .and_then(|f| self.open_popup_index_of(f))
                        .is_some_and(|index| Some(index) == top_modal);
                    if !in_popup {
                        return EventResult::Ignored;
                    }
                    // 继续走下面的浮层命中分支
                }
                _ => {}
            }
        }

        // 有效 capture 优先于模态、浮层与普通命中：拖拽可能已经越界，不能
        // 因为指针下面换成了别的控件就中断手势。
        //
        // 之后位置事件优先走浮层。模态浮层拥有唯一路由权：
        //   - 最上层打开的模态内部：正常 Capture → Target → Bubble；
        //   - 模态外部：吞掉，不能落到低层浮层、主树或背景 pointer capture。
        //
        // 非模态浮层只有命中时才接管；点在外部时 MouseDown 关闭全部浮层，
        // 其余位置事件继续落到主树。
        if let Some(pos) = positional_pos(event) {
            if matches!(
                event,
                UiEvent::MouseMove { .. }
                    | UiEvent::PointerMove { .. }
                    | UiEvent::MouseUp { .. }
                    | UiEvent::PointerUp { .. }
            ) {
                let pointer = event.pointer_id().unwrap_or(PointerId::MOUSE);
                if let Some(cap) = self.capture_for(pointer).cloned() {
                    if self.capture_is_valid(&cap) {
                        let result = self.dispatch_capture(&cap, event);
                        if let Some((_, button)) = pointer_up_parts(event) {
                            if capture_matches_up(&cap, button) {
                                self.clear_pointer_capture_for(pointer);
                                if pointer == PointerId::MOUSE {
                                    self.pointer_button = None;
                                }
                            }
                        }
                        return result;
                    }
                    self.clear_pointer_capture_lost_for(pointer);
                }
            }

            if let Some(index) = self.top_modal_popup_index() {
                let popup_id = self.popups[index].id.clone();
                if self.popups[index].rect.contains(pos) {
                    let result = self.dispatch_popup_positional(index, pos, event);
                    self.note_popup_dispatch(&popup_id, event, self.pointer_button);
                    if let Some(pointer) = pointer_up_pointer(event) {
                        self.clear_pointer_capture_for(pointer);
                        if pointer == PointerId::MOUSE {
                            self.pointer_button = None;
                        }
                    }
                    return result;
                }
                if let Some(pointer) = pointer_up_pointer(event) {
                    self.clear_pointer_capture_for(pointer);
                    if pointer == PointerId::MOUSE {
                        self.pointer_button = None;
                    }
                }
                return EventResult::Handled;
            }

            if self.popups.iter().any(popup_is_visible) {
                if let Some(index) = self.popup_index_at(pos) {
                    let popup_id = self.popups[index].id.clone();
                    let result = self.dispatch_popup_positional(index, pos, event);
                    self.note_popup_dispatch(&popup_id, event, self.pointer_button);
                    if let Some(pointer) = pointer_up_pointer(event) {
                        self.clear_pointer_capture_for(pointer);
                        if pointer == PointerId::MOUSE {
                            self.pointer_button = None;
                        }
                    }
                    return result;
                }
                if let Some((pointer, button)) = pointer_down_parts(event) {
                    self.close_all_popups();
                    self.arm_dismiss_guard(DismissGuard { pointer, button });
                    return EventResult::Handled;
                }
            }
        }

        // Tab / Shift+Tab：**焦点组件声明要自己处理时放行**，否则走焦点遍历。
        // 终端用它做 shell 补全；`TextArea` 在显式开启 `tab_indents(true)` 时用它做缩进。
        //
        // `Ctrl+Tab` 不看 `wants_tab`；是否真的 Traverse 由 `tab_route` 判定，
        // 没有其它目标时放行浏览器默认 Tab，避免单控件陷阱。
        let tab_mods = match event {
            UiEvent::Key {
                key: crate::event::Key::Tab,
                modifiers,
            }
            | UiEvent::KeyRepeat {
                key: crate::event::Key::Tab,
                modifiers,
            } => Some(*modifiers),
            _ => None,
        };
        if let Some(modifiers) = tab_mods {
            let wants = !modifiers.ctrl
                && self
                    .focus
                    .as_deref()
                    .and_then(|id| self.find_any(id))
                    .map(|n| n.wants_tab())
                    .unwrap_or(false);
            if !wants {
                let delta = if modifiers.shift { -1 } else { 1 };
                let popup = self
                    .focus
                    .as_deref()
                    .and_then(|id| self.open_popup_index_of(id));
                let moved = match popup {
                    Some(index) => self.focus_next_in_popup(index, delta),
                    None => self.focus_next(delta),
                };
                return if moved {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                };
            }
        }

        // MouseMove 的命中有一次复用机会：悬停跟踪与正式派发都需要同一条
        // `paint_order` 扫描。Modal 门禁不缓存，因为它可能在 Enter/Leave 里变化。
        let mut cached_hit: Option<Option<usize>> = None;

        // 悬停追踪：只让"旧节点 + 新节点"两块区域变脏。
        // 触摸没有悬停语义，不驱动 hover。
        let hover_pos = match event {
            UiEvent::MouseMove { pos } => Some(*pos),
            UiEvent::PointerMove { pos, kind, .. } if kind.supports_hover() => Some(*pos),
            _ => None,
        };
        if let Some(pos) = hover_pos {
            // 指针被捕获时不更新悬停：拖拽中鼠标会划过别的控件，
            // 若那时切换悬停目标，工具提示会在拖拽中闪现，且与
            // "按住期间所有移动都给捕获者"的语义矛盾。
            let hover_pointer = event.pointer_id().unwrap_or(PointerId::MOUSE);
            if self.capture_for(hover_pointer).is_none() {
                // 复用后面的目标路径缓冲：同一事件稍后还要用它装命中路径，
                // 这里先清空并复用容量。没有命中时保持空路径，但用 `had_new`
                // 区分"根节点（空路径合法）"与"真的什么都没命中"。
                let mut hover_path = std::mem::take(&mut self.path_buf);
                hover_path.clear();
                let raw_hit = self.raw_hit_index(pos);
                cached_hit = Some(raw_hit);
                let had_new = match raw_hit {
                    Some(i) if self.modal_allows(pos) => {
                        self.path_of_into(i, &mut hover_path);
                        true
                    }
                    _ => false,
                };
                let next_id = if had_new {
                    self.node_at_ref(&hover_path).map(|n| n.id())
                } else {
                    None
                };
                // **先比较借用，再决定是否分配**：同一控件内连续移动是最高频
                // 的场景，旧实现每个事件都构造两条 String 和一条 Vec。
                if next_id != self.hovered.as_deref() {
                    let new = next_id.map(|id| id.to_string());
                    let old = self.hovered.take();
                    // **只标脏真正会改变外观的节点**。
                    // 容器的矩形就是屏幕的一大块（root 滚 100%），而容器
                    // 不画悬停态 → 直接跳过，否则鼠标一动就是整屏重绘。
                    // **极简：悬停变了就标脏**（旧节点 + 新节点）。
                    // 不再做"容器不画悬停态所以跳过"的判定——那类优化
                    // 正是引入难查 bug 的地方；web 端已经回到整帧重绘，多标几十像素无所谓。
                    if let Some(ref old_id) = old {
                        self.invalidate(old_id);
                    }
                    if let Some(ref next) = new {
                        self.invalidate(next);
                    }
                    self.hovered = new;

                    // 先发 Leave（旧节点）再发 Enter（新节点）。
                    //
                    // 为什么用 `dispatch_to` 而不是在当前遍历里附带：
                    // Enter/Leave 是**定向**事件，它们不应该像 MouseMove 那样走命中链。
                    // **冒泡到祖先**：包装型控件（如 TooltipHost）的命中点在子控件上，
                    // 若只发给命中节点，它永远不知道自己被悬停。
                    // 顺序：目标 → 根（与 DOM 的 mouseover/mouseout 一致）。
                    if let Some(old_id) = old {
                        self.dispatch_hover_leave(&old_id);
                    }
                    if had_new {
                        // 新节点路径已经算好，不必再 `find_path` 一遍。
                        for k in (0..=hover_path.len()).rev() {
                            let _ =
                                self.dispatch_target_only(&hover_path[..k], &UiEvent::MouseEnter);
                        }
                    }
                }
                self.path_buf = hover_path;
            }
        }

        let positional = matches!(
            event,
            UiEvent::Wheel { .. }
                | UiEvent::Scroll { .. }
                | UiEvent::MouseDown { .. }
                | UiEvent::MouseUp { .. }
                | UiEvent::MouseMove { .. }
                | UiEvent::PointerDown { .. }
                | UiEvent::PointerUp { .. }
                | UiEvent::PointerMove { .. }
                | UiEvent::FileDrop { .. }
        );

        // 把目标路径搬进复用缓冲：之后不再分配，也不与 &mut self 冲突
        let mut path = std::mem::take(&mut self.path_buf);
        path.clear();

        let hit = match event {
            UiEvent::Wheel { pos, .. }
            | UiEvent::Scroll { pos, .. }
            | UiEvent::MouseDown { pos, .. }
            | UiEvent::MouseUp { pos, .. }
            | UiEvent::MouseMove { pos, .. }
            | UiEvent::PointerDown { pos, .. }
            | UiEvent::PointerUp { pos, .. }
            | UiEvent::PointerMove { pos, .. }
            | UiEvent::FileDrop { pos, .. } => {
                let raw = cached_hit.unwrap_or_else(|| self.raw_hit_index(*pos));
                if self.modal_allows(*pos) {
                    raw
                } else {
                    None
                }
            }
            _ => None,
        };

        let mut has_target = false;

        if positional {
            if let Some(i) = hit {
                self.path_of_into(i, &mut path);
                has_target = true;
            }
        } else if matches!(
            event,
            UiEvent::Key { .. }
                | UiEvent::KeyRepeat { .. }
                | UiEvent::KeyUp { .. }
                | UiEvent::Text(_)
                | UiEvent::Compose(_)
                | UiEvent::ComposeSnapshot(_)
                | UiEvent::DeleteSurroundingText(_)
                | UiEvent::ReplaceTextRange(_)
                | UiEvent::Action { .. }
        ) {
            if let Some(fp) = self.focus_path.clone() {
                path.extend_from_slice(&fp);
                has_target = true;
            }
        }

        // **浮层里的焦点不在主树路径上**（`focus_path` 为 `None`）。
        // 键盘/文本/动作事件必须直接路由到浮层内持有焦点的控件，否则
        // 菜单与下拉列表打开后完全收不到键盘。位置事件已在上面单独处理。
        let popup_focus = if !has_target
            && matches!(
                event,
                UiEvent::Key { .. }
                    | UiEvent::KeyRepeat { .. }
                    | UiEvent::KeyUp { .. }
                    | UiEvent::Text(_)
                    | UiEvent::Compose(_)
                    | UiEvent::ComposeSnapshot(_)
                    | UiEvent::DeleteSurroundingText(_)
                    | UiEvent::ReplaceTextRange(_)
                    | UiEvent::Action { .. }
            ) {
            self.focus.as_deref().and_then(|id| {
                let index = self.open_popup_index_of(id)?;
                let allowed = self
                    .top_modal_popup_index()
                    .is_none_or(|modal| modal == index)
                    && self.popups.get(index).is_some_and(|popup| {
                        find_path_in(popup.widget.as_ref(), id)
                            .is_some_and(|path| !path_has_disabled(popup.widget.as_ref(), &path))
                    });
                allowed.then_some((index, id.to_string()))
            })
        } else {
            None
        };

        // P6.5 树级 disabled 门控：
        // - 禁用节点及其整棵子树不接收交互事件；
        // - 触碰禁用子树时事件被吞掉（Handled），不会穿透到同层或下层控件；
        // - 滚轮/精确滚动是例外：截断到禁用节点之前的已启用祖先，外层滚动容器继续滚；
        // - 键盘/文本/动作遇禁用焦点返回 Ignored，让应用级快捷键仍可兜底。
        let mut disabled_consume = false;
        let mut disabled_skip = false;
        if has_target && is_disabled_gated_event(event) {
            match enabled_path_prefix_before_disabled(self.root.as_ref(), &path) {
                None => {
                    if positional {
                        disabled_consume = true;
                    } else {
                        disabled_skip = true;
                    }
                }
                Some(prefix) if prefix < path.len() => {
                    if positional && is_scroll_chain_event(event) {
                        path.truncate(prefix);
                    } else if positional {
                        disabled_consume = true;
                    } else {
                        disabled_skip = true;
                    }
                }
                Some(_) => {}
            }
        }
        let routed = (has_target && !disabled_consume && !disabled_skip) || popup_focus.is_some();

        let result = if disabled_consume {
            EventResult::Handled
        } else if disabled_skip {
            EventResult::Ignored
        } else if let Some((index, id)) = popup_focus {
            let mut ctx = self.event_ctx_for(event);
            ctx.phase = EventPhase::Target;
            ctx.target = self.target_buf_for_id(&id);
            let result = self
                .popups
                .get_mut(index)
                .and_then(|popup| find_in_mut(popup.widget.as_mut(), &id))
                .map(|node| deliver_event(node, &mut ctx, event))
                .unwrap_or(EventResult::Ignored);
            self.finish_dispatch(ctx, result)
        } else if has_target {
            if positional {
                self.dispatch_path(&path, event)
            } else {
                self.dispatch_target_only(&path, event)
            }
        } else if matches!(event, UiEvent::Focus(_) | UiEvent::Resize | UiEvent::Tick) {
            self.dispatch_broadcast(event)
        } else {
            EventResult::Ignored
        };

        self.path_buf = path;

        // 只有匹配起手按钮的抬起才解除该指针的捕获；不匹配的抬起已在入口
        // 被吞掉，这里再校验一次以防其他路径误清。
        if let Some((pointer, button)) = pointer_up_parts(event) {
            let should_release = self
                .capture_for(pointer)
                .is_none_or(|cap| !self.capture_is_valid(cap) || capture_matches_up(cap, button));
            if should_release {
                self.clear_pointer_capture_for(pointer);
                if pointer == PointerId::MOUSE {
                    self.pointer_button = None;
                }
            }
        }

        // 快捷键是焦点控件的兜底：编辑/导航手势先由控件消费，只有它明确
        // 返回 `Ignored` 才让应用级绑定接管。这样 `Ctrl+C` 不会在文本框里
        // 触发“创建副本”，而 `Ctrl+S` 在任何焦点下都能保存。
        let result = if !result.is_handled() && self.dispatch_shortcut(event, shortcut_dispatch) {
            EventResult::Handled
        } else {
            result
        };

        // 有明确目标（普通路径 / 浮层焦点）的脏区已在 `finish_dispatch`
        // 里按目标落实；这里只补广播事件：它没有单一 target，要用广播期间
        // 收集到的矩形逐块标脏。之前这里 `invalidate_all()`，于是"终端每帧
        // Tick 读到 PTY 数据"会触发整窗重绘（§35 的性能隐患）。
        if !routed && result.needs_redraw() && !result.needs_relayout() {
            if self.broadcast_rects.is_empty() {
                self.invalidate_all();
            } else {
                let rects = std::mem::take(&mut self.broadcast_rects);
                for r in &rects {
                    self.add_dirty_rect(*r);
                }
                self.broadcast_rects = rects;
                self.broadcast_rects.clear();
            }
        }

        result
    }

    /// 处理 `PointerCancel`：结束该指针的手势，不合成任何 `MouseUp`。
    ///
    /// - 有捕获：沿捕获路径派发 `PointerCancel`（只有声明指针事件族的控件会
    ///   直接收到）；传统控件改为收到一次 `pointer_capture_lost`。
    /// - 无捕获：沿当前命中路径派发取消（同样只到指针感知控件）。
    /// - 无论哪种情况，都清掉该指针的捕获、按钮记录与 dismiss 守卫；取消
    ///   鼠标指针时还会清理悬停并派发 `MouseLeave`。
    fn handle_pointer_cancel(
        &mut self,
        pointer: PointerId,
        kind: PointerKind,
        pos: Pos,
    ) -> EventResult {
        let event = UiEvent::PointerCancel { pointer, kind, pos };
        let capture = self
            .captures
            .iter()
            .position(|cap| cap.pointer == pointer)
            .map(|index| self.captures.remove(index));
        let had_capture = capture.is_some();
        let mut result = EventResult::Ignored;
        if let Some(cap) = capture {
            let target_accepts = match &cap.owner {
                CaptureOwner::Main => self
                    .find(&cap.target)
                    .is_some_and(|node| node.accepts_pointer_events()),
                CaptureOwner::Popup(id) => self
                    .popups
                    .iter()
                    .find(|popup| popup.id == *id && popup_is_visible(popup))
                    .and_then(|popup| find_in(popup.widget.as_ref(), &cap.target))
                    .is_some_and(|node| node.accepts_pointer_events()),
            };
            let mut ctx = self.event_ctx_for(&event);
            ctx.target = self.target_buf_for_id(&cap.target);
            let delivered = match &cap.owner {
                CaptureOwner::Main => {
                    dispatch_rec(self.root.as_mut(), &cap.path, &mut ctx, &event).0
                }
                CaptureOwner::Popup(id) => self
                    .open_popup_index_of(id)
                    .map(|index| {
                        dispatch_rec(
                            self.popups[index].widget.as_mut(),
                            &cap.path,
                            &mut ctx,
                            &event,
                        )
                        .0
                    })
                    .unwrap_or(EventResult::Ignored),
            };
            result = self.finish_dispatch(ctx, delivered);
            if !target_accepts {
                self.notify_capture_lost_in(&cap);
            }
        } else {
            let popup_index = if let Some(index) = self.top_modal_popup_index() {
                self.popups[index].rect.contains(pos).then_some(index)
            } else {
                self.popup_index_at(pos)
            };
            if let Some(index) = popup_index {
                let popup = &self.popups[index];
                let hit_id = deepest_at(popup.widget.as_ref(), pos)
                    .map(|node| node.id().to_string())
                    .unwrap_or_else(|| popup.id().to_string());
                if let Some(path) = find_path_in(self.popups[index].widget.as_ref(), &hit_id) {
                    let mut ctx = self.event_ctx_for(&event);
                    ctx.target = self.target_buf_for_id(&hit_id);
                    let delivered =
                        dispatch_rec(self.popups[index].widget.as_mut(), &path, &mut ctx, &event).0;
                    result = self.finish_dispatch(ctx, delivered);
                }
            } else if self.top_modal_popup_index().is_none() {
                if let Some(index) = self.raw_hit_index(pos).filter(|_| self.modal_allows(pos)) {
                    let mut path = Vec::new();
                    self.path_of_into(index, &mut path);
                    let mut ctx = self.event_ctx_for(&event);
                    let target = self
                        .node_at_ref(&path)
                        .map(|node| node.id().to_string())
                        .unwrap_or_default();
                    ctx.target = self.target_buf_for_id(&target);
                    let delivered = dispatch_rec(self.root.as_mut(), &path, &mut ctx, &event).0;
                    result = self.finish_dispatch(ctx, delivered);
                }
            }
        }

        self.dismiss_guards.retain(|guard| guard.pointer != pointer);
        if pointer == PointerId::MOUSE {
            self.pointer_button = None;
        }
        if pointer == PointerId::MOUSE || kind.supports_hover() {
            self.clear_hover_with_leave();
        }
        if had_capture {
            result.merge(EventResult::Handled)
        } else {
            result
        }
    }

    /// 沿路径做三阶段派发：每个节点只访问一次，O(depth)。
    fn dispatch_path(&mut self, path: &[usize], event: &UiEvent) -> EventResult {
        let mut ctx = self.event_ctx_for(event);
        ctx.target = self.target_buf_for_path(path);

        let (result, _stopped) = dispatch_rec(self.root.as_mut(), path, &mut ctx, event);
        self.finish_dispatch(ctx, result)
    }

    /// 拖放会话期间的输入路由。
    ///
    /// 返回 `Some(result)` 表示本事件已由会话消费（不再走普通命中/捕获路径）；
    /// `None` 表示与拖放无关，继续走常规派发。
    fn handle_drag_event(&mut self, event: &UiEvent) -> Option<EventResult> {
        let pointer = self.drag.as_ref().map(|drag| drag.pointer)?;
        match event {
            UiEvent::MouseMove { pos } | UiEvent::PointerMove { pos, .. } => {
                if event.pointer_id().unwrap_or(PointerId::MOUSE) != pointer {
                    return None;
                }
                Some(self.update_drag_target(*pos, true))
            }
            UiEvent::MouseUp { pos, button, .. } | UiEvent::PointerUp { pos, button, .. } => {
                if event.pointer_id().unwrap_or(PointerId::MOUSE) != pointer {
                    return None;
                }
                if !self
                    .drag
                    .as_ref()
                    .is_some_and(|drag| drag.button.is_none_or(|expected| expected == *button))
                {
                    return Some(EventResult::Handled);
                }
                Some(self.finish_drag(*pos))
            }
            UiEvent::PointerCancel {
                pointer: cancelled,
                kind,
                pos,
            } if *cancelled == pointer => {
                self.cancel_drag_if_any();
                // 交回常规取消路径：它会把 `PointerCancel` 送给指针感知的
                // 源控件、对传统控件调用 `pointer_capture_lost`，并清理
                // 捕获/按钮/悬停状态。
                Some(self.handle_pointer_cancel(*cancelled, *kind, *pos))
            }
            UiEvent::Key {
                key: crate::event::Key::Escape,
                ..
            }
            | UiEvent::KeyRepeat {
                key: crate::event::Key::Escape,
                ..
            } => {
                // 只取消会话，**不**释放捕获：指针仍按着，释放会让随后的
                // 抬起落到别的控件上，产生一次用户没有意图的点击。
                self.cancel_drag_if_any();
                Some(EventResult::Handled)
            }
            _ => None,
        }
    }

    /// 指针移动：重新解析可接受目标，并在目标变化时派发 Leave/Enter。
    ///
    /// `notify_source = false` 用于会话刚建立时的首次协商：源控件此时才收到
    /// `DragStart`，不需要再补一条同位置的 `DragMove`。
    fn update_drag_target(&mut self, pos: Pos, notify_source: bool) -> EventResult {
        let Some((source, payload)) = self
            .drag
            .as_ref()
            .map(|session| (session.source.clone(), session.payload.clone()))
        else {
            return EventResult::Ignored;
        };
        let next = self.drop_target_at(pos, &payload);
        let previous = self.drag.as_ref().and_then(|drag| drag.target.clone());
        // 源控件不再收到普通 MouseMove，用 DragMove 让预览跟随指针。
        let mut result = if notify_source {
            self.dispatch_to(
                &source,
                &UiEvent::DragMove {
                    payload: payload.clone(),
                    pos,
                },
            )
        } else {
            EventResult::Ignored
        };

        if previous != next {
            if let Some(old) = previous {
                result = result.merge(self.dispatch_to(
                    &old,
                    &UiEvent::DragLeave {
                        payload: payload.clone(),
                    },
                ));
            }
            if let Some(ref new) = next {
                result = result.merge(self.dispatch_to(
                    new,
                    &UiEvent::DragEnter {
                        payload: payload.clone(),
                        pos,
                    },
                ));
            }
            if let Some(session) = self.drag.as_mut() {
                session.target = next.clone();
            }
        }

        if let Some(target) = &next {
            result = result.merge(self.dispatch_to(target, &UiEvent::DragOver { payload, pos }));
        }
        result.merge(EventResult::Redraw)
    }

    /// 指针抬起：把 `Drop` 交给当前目标，然后结束会话。
    fn finish_drag(&mut self, pos: Pos) -> EventResult {
        let Some(session) = self.drag.take() else {
            return EventResult::Ignored;
        };
        let payload = session.payload.clone();
        // 抬起点可能与前一条 Move 不同：按最终位置重新解析目标。
        let target = self.drop_target_at(pos, &payload);
        let mut result = EventResult::Ignored;
        let changed = target.as_deref() != session.target.as_deref();
        if changed {
            if let Some(old) = session.target.as_ref() {
                result = result.merge(self.dispatch_to(
                    old,
                    &UiEvent::DragLeave {
                        payload: payload.clone(),
                    },
                ));
            }
            if let Some(new) = target.as_ref() {
                result = result.merge(self.dispatch_to(
                    new,
                    &UiEvent::DragEnter {
                        payload: payload.clone(),
                        pos,
                    },
                ));
            }
        }
        // `Drop` 只有目标真正接受时才算放置成功；`Ignored` 表示业务拒绝
        // （索引越界、权限不足等），源必须回滚。
        let dropped = match &target {
            Some(target) => self
                .dispatch_to(
                    target,
                    &UiEvent::Drop {
                        payload: payload.clone(),
                        pos,
                    },
                )
                .is_handled(),
            None => false,
        };
        // 每个 `DragEnter` 都必须有配对的 `DragLeave`：会话结束后指针已经
        // 不再"停在"目标上，目标据此清掉高亮/插入线。
        if let Some(target) = target.as_ref() {
            result = result.merge(self.dispatch_to(
                target,
                &UiEvent::DragLeave {
                    payload: payload.clone(),
                },
            ));
        }
        result =
            result.merge(self.dispatch_to(&session.source, &UiEvent::DragEnd { payload, dropped }));
        // `DragEnd` 回调里源可以立刻发起下一次拖拽（例如"拖出后继续拖下一项"）。
        // 那种情况下捕获已经属于新会话，不能按旧会话把它清掉。
        let chained = self
            .drag
            .as_ref()
            .is_some_and(|next| next.pointer == session.pointer);
        if !chained {
            self.clear_pointer_capture_for(session.pointer);
            if session.pointer == PointerId::MOUSE {
                self.pointer_button = None;
            }
        }
        result.merge(EventResult::Redraw)
    }

    /// 找到位置 `pos` 下最近的、接受该载荷的拖放目标。
    ///
    /// 从最深命中节点向上冒泡：控件可以只声明 `drop_target` 而不改变命中
    /// 形状。禁用/关闭节点跳过；浮层按现有模态/非模态规则参与。
    fn drop_target_at(&self, pos: Pos, payload: &crate::event::DragPayload) -> Option<String> {
        if let Some(index) = self.top_modal_popup_index() {
            let popup = self.popups.get(index)?;
            if popup.rect.is_empty() || !popup.rect.contains(pos) {
                return None;
            }
            return drop_target_in_popup(popup, pos, payload);
        }
        if !self.modal_allows(pos) {
            return None;
        }
        if let Some(index) = self.popup_index_at(pos) {
            let popup = self.popups.get(index)?;
            return drop_target_in_popup(popup, pos, payload);
        }
        let hit_index = self.raw_hit_index(pos)?;
        // 还原路径后从命中节点向上找第一个接受者。
        let mut path = Vec::new();
        let mut idx = hit_index;
        while let Some(parent) = self.paint_order[idx].parent {
            path.push(self.paint_order[idx].slot);
            idx = parent;
        }
        path.reverse();
        drop_target_along_path(self.root.as_ref(), &path, payload)
    }

    /// 把位置事件沿捕获 owner 自己的路径派发。
    ///
    /// 捕获状态保存的是 owner 内的相对路径：主树相对 `root`，浮层相对该
    /// `Popup` 根。即便指针已经移出控件/浮层矩形，也仍按 Capture → Target
    /// → Bubble 整条路径送达。
    fn dispatch_capture(&mut self, cap: &CaptureState, event: &UiEvent) -> EventResult {
        let mut ctx = self.event_ctx_for(event);
        ctx.pointer_kind = cap.kind;
        ctx.target = self.target_buf_for_id(&cap.target);

        let result = match &cap.owner {
            CaptureOwner::Main => dispatch_rec(self.root.as_mut(), &cap.path, &mut ctx, event).0,
            CaptureOwner::Popup(id) => {
                let Some(index) = self.open_popup_index_of(id) else {
                    return EventResult::Ignored;
                };
                dispatch_rec(
                    self.popups[index].widget.as_mut(),
                    &cap.path,
                    &mut ctx,
                    event,
                )
                .0
            }
        };
        let merged = self.finish_dispatch(ctx, result);
        if let CaptureOwner::Popup(id) = &cap.owner {
            if self.open_popup_index_of(id).is_none() && self.popup_index_of(id).is_some() {
                self.close_popup(id);
            }
            // 拖拽期间控件可能自己关闭浮层；MouseUp 自关不布防，避免吞掉
            // 下一次正常点击。
            self.note_popup_dispatch(id, event, cap.button);
        }
        merged
    }

    /// 浮层派发后如果它已关闭，为后续配对 MouseUp 布防。
    fn note_popup_dispatch(
        &mut self,
        popup_id: &str,
        event: &UiEvent,
        button_hint: Option<MouseButton>,
    ) {
        if is_pointer_up_event(event) {
            return;
        }
        let pointer_button = pointer_down_parts(event)
            .map(|(pointer, button)| (pointer, Some(button)))
            .unwrap_or_else(|| {
                (
                    event.pointer_id().unwrap_or(PointerId::MOUSE),
                    button_hint.or(self.pointer_button),
                )
            });
        if let (pointer, Some(button)) = pointer_button {
            if self.open_popup_index_of(popup_id).is_none() {
                self.arm_dismiss_guard(DismissGuard { pointer, button });
            }
        }
    }

    fn arm_dismiss_guard(&mut self, guard: DismissGuard) {
        self.dismiss_guards.retain(|existing| {
            !(existing.pointer == guard.pointer && existing.button == guard.button)
        });
        self.dismiss_guards.push(guard);
    }

    /// 把位置事件派发给浮层子树内的最深命中控件。
    ///
    /// 浮层不在主树 `paint_order` 里，不能走 `dispatch_path`；但路径仍然
    /// 相对浮层根，三阶段语义与普通树完全一致。
    fn dispatch_popup_positional(
        &mut self,
        index: usize,
        pos: Pos,
        event: &UiEvent,
    ) -> EventResult {
        if !self.popups.get(index).is_some_and(popup_is_visible) {
            return EventResult::Ignored;
        }
        let Some(popup_id) = self.popups.get(index).map(|popup| popup.id().to_string()) else {
            return EventResult::Ignored;
        };
        let hit_id = {
            let popup = &self.popups[index];
            deepest_at(popup.widget.as_ref(), pos)
                .map(|node| node.id().to_string())
                .unwrap_or_else(|| popup_id.clone())
        };
        let Some(path) = self
            .popups
            .get(index)
            .filter(|popup| popup_is_visible(popup))
            .and_then(|popup| {
                let root = popup.widget.as_ref();
                find_path_in(root, &hit_id).filter(|path| path_is_open_in(root, path))
            })
        else {
            return EventResult::Ignored;
        };
        let mut path = path;
        if is_disabled_gated_event(event) {
            match enabled_path_prefix_before_disabled(self.popups[index].widget.as_ref(), &path) {
                None => return EventResult::Handled,
                Some(prefix) if prefix < path.len() => {
                    if is_scroll_chain_event(event) {
                        path.truncate(prefix);
                    } else {
                        return EventResult::Handled;
                    }
                }
                Some(_) => {}
            }
        }

        let mut ctx = self.event_ctx_for(event);
        ctx.target = self.target_buf_for_id(&hit_id);
        let result = self
            .popups
            .get_mut(index)
            .map(|popup| dispatch_rec(popup.widget.as_mut(), &path, &mut ctx, event).0)
            .unwrap_or(EventResult::Ignored);
        let merged = self.finish_dispatch(ctx, result);

        // 控件自己关闭（is_open == false）时，浮层容器随之摘除。
        let should_close = self
            .popups
            .iter()
            .find(|popup| popup.id() == popup_id)
            .is_some_and(|popup| !popup.widget.is_open());
        if should_close {
            self.close_popup(&popup_id);
        }
        merged
    }

    /// 只把事件投给路径末端（键盘/文本/动作/RPC）。
    fn dispatch_target_only(&mut self, path: &[usize], event: &UiEvent) -> EventResult {
        // 直接定向投递（RPC / a11y 虚拟动作 / 命令路由）也必须服从同一
        // visibility/disabled 契约：隐藏路径（包括被隐藏祖先覆盖的路径）不得收事件。
        if !path_is_open_in(self.root.as_ref(), path) {
            return EventResult::Ignored;
        }
        if is_disabled_gated_event(event) && path_has_disabled(self.root.as_ref(), path) {
            return EventResult::Ignored;
        }
        // 注意：空路径是合法的 —— 它表示根节点本身。
        let mut ctx = self.event_ctx_for(event);
        ctx.phase = EventPhase::Target;
        ctx.target = self.target_buf_for_path(path);

        let result = match self.node_at_mut(path) {
            Some(node) => deliver_event(node, &mut ctx, event),
            None => EventResult::Ignored,
        };

        self.finish_dispatch(ctx, result)
    }

    /// 把事件直接投递给指定节点（不走命中测试，也不冒泡）。
    ///
    /// RPC、命令路由、测试都走这里。
    pub fn dispatch_to(&mut self, id: &str, event: &UiEvent) -> EventResult {
        self.dispatch_to_event(id, event).result
    }

    /// 把事件直接投递给指定节点，并返回默认动作取消状态。
    pub fn dispatch_to_event(&mut self, id: &str, event: &UiEvent) -> DispatchOutcome {
        self.last_dispatch_default_prevented = false;
        let result = if self.debug_trace.is_none() || !debug_trace_captures(event) {
            self.dispatch_to_impl(id, event)
        } else {
            let focus_before = self.focus.clone();
            let commands_before = self.pending.len();
            self.target_buf.clear();
            let result = self.dispatch_to_impl(id, event);
            self.record_debug_trace(event, focus_before, commands_before, result, None);
            result
        };
        DispatchOutcome {
            result,
            default_prevented: self.last_dispatch_default_prevented,
        }
    }

    fn dispatch_to_impl(&mut self, id: &str, event: &UiEvent) -> EventResult {
        self.sweep_closed_popups();
        #[cfg(debug_assertions)]
        self.debug_assert_dispatch_invariants("dispatch_to");
        if let Some(path) = self.find_path(id) {
            return self.dispatch_target_only(&path, event);
        }
        // 浮层里的真实控件不在根树路径里，但仍是可收事件的控件。
        if let Some(index) = self.open_popup_index_of(id) {
            return self.dispatch_popup_target(index, id, event);
        }
        // 合成节点（表格行、列表项、菜单项…）没有真实 widget；让合成它的
        // 容器把动作翻译成自己的 Action，再投给真实父控件。
        if let Some((parent, translated)) = self.a11y_virtual_route(id, event) {
            if parent != id
                && (self.find_path(&parent).is_some()
                    || self.open_popup_index_of(&parent).is_some())
            {
                return self.dispatch_to_impl(&parent, &translated);
            }
        }
        EventResult::Ignored
    }

    /// 把无障碍虚拟节点解析成真正可聚焦的控件 id。
    ///
    /// 真实节点与浮层节点原样返回；合成节点返回其父容器。平台后端收到
    /// AccessKit 的 Focus/Blur 时必须先经过这里，否则 `set_focus` 会因
    /// `find_path` 找不到虚拟 id 而直接拒绝。
    pub fn a11y_focus_target(&self, id: &str) -> Option<String> {
        let visible_main = self
            .find_path(id)
            .is_some_and(|path| path_is_open_in(self.root.as_ref(), &path));
        if visible_main || self.open_popup_index_of(id).is_some() {
            return Some(id.to_string());
        }
        find_virtual_parent(self.root.as_ref(), id).or_else(|| {
            self.popups
                .iter()
                .rev()
                .filter(|popup| popup_is_visible(popup))
                .find_map(|p| find_virtual_parent(p.widget.as_ref(), id))
        })
    }

    /// 一次性解析虚拟节点的父控件与翻译后的事件。
    fn a11y_virtual_route(&self, id: &str, event: &UiEvent) -> Option<(String, UiEvent)> {
        translate_virtual(self.root.as_ref(), id, event).or_else(|| {
            self.popups
                .iter()
                .rev()
                .filter(|popup| popup_is_visible(popup))
                .find_map(|p| translate_virtual(p.widget.as_ref(), id, event))
        })
    }

    /// 把事件投给浮层内部的真实控件（只走 Target 阶段，与 `dispatch_to` 同语义）。
    fn dispatch_popup_target(&mut self, index: usize, id: &str, event: &UiEvent) -> EventResult {
        let target_visible = self.popups.get(index).is_some_and(|popup| {
            if !popup_is_visible(popup) {
                return false;
            }
            let root = popup.widget.as_ref();
            find_path_in(root, id).is_some_and(|path| path_is_open_in(root, &path))
        });
        if !target_visible {
            return EventResult::Ignored;
        }
        let Some(popup_id) = self.popups.get(index).map(|p| p.id().to_string()) else {
            return EventResult::Ignored;
        };
        let mut ctx = self.event_ctx_for(event);
        ctx.phase = EventPhase::Target;
        ctx.target = self.target_buf_for_id(id);
        let result = self
            .popups
            .get_mut(index)
            .and_then(|popup| find_in_mut(popup.widget.as_mut(), id))
            .map(|node| deliver_event(node, &mut ctx, event))
            .unwrap_or(EventResult::Ignored);
        let merged = self.finish_dispatch(ctx, result);
        // 与 `dispatch` 的浮层分支一致：控件自己关闭后，浮层要跟着摘掉。
        let should_close = self
            .popups
            .iter()
            .find(|p| p.id() == popup_id)
            .is_some_and(|p| !p.widget.is_open());
        if should_close {
            self.close_popup(&popup_id);
        }
        merged
    }

    /// 统一收尾：合并标志、搬运命令、落实焦点与指针捕获。
    ///
    /// 输入：本次派发的 `ctx` 与组件返回的 `result`。
    /// 失败：无（不 panic）。若 `result` 要求 Relayout，会在此处标记布局失效——
    /// 这是**所有入口**（dispatch / dispatch_to / RPC）共用的语义，
    /// 否则 RPC 触发的 Relayout 会变成空操作，索引与布局永远停在旧状态。
    fn finish_dispatch(&mut self, ctx: EventCtx, result: EventResult) -> EventResult {
        self.finish_dispatch_with(ctx, result, true)
    }

    /// `followups=false`：保留命令、重绘/重排、IME、动画、指针捕获和语义失效，
    /// 但不落实 focus/close/popup 请求。用于关闭浮层前的失焦通知——控件必须
    /// 收到真实 `Focus(false)`，树本身不能被这次通知反向拆除。
    fn finish_dispatch_with(
        &mut self,
        mut ctx: EventCtx,
        result: EventResult,
        followups: bool,
    ) -> EventResult {
        // 记录"谁请求了重排"：Relayout 的脏区要标在它身上（见 dispatch 分支）
        self.relayout_from = ctx.relayout_from.take();
        // 焦点快照只用于本次事件；提前归还容量，后面 `set_focus` 触发的
        // 嵌套 Focus 派发也能直接复用。
        if let Some(focus) = ctx.focus.take() {
            self.focus_buf = Some(focus);
        }
        let mut merged = ctx.finish(result);
        if ctx.default_prevented {
            self.last_dispatch_default_prevented = true;
        }
        // 搬走而不是 clone：目标 id 已经在这场事件里构造过一次，再复制一遍
        // 会让每次 MouseMove 多一次堆分配。只有动画请求需要额外持有时才复制。
        let target = std::mem::take(&mut ctx.target);
        // 脏粒度：Relayout 连尺寸都重算，Redraw 只重画目标。
        //
        // 归口到这里后，`dispatch()` 不必再额外构造一份 `target_id`；特别是
        // 高频 MouseMove 返回 Handled 时，目标字符串只在这里短暂使用一次。
        if merged.needs_relayout() {
            // Relayout 是持久化的树状态：即使调用方只读取返回值而不再查询
            // `take_layout_request()`，下一次运行时帧也必须进入 layout。
            self.layout_requested = true;
            let relayout_from = self.relayout_from.clone();
            let who = relayout_from.as_deref().or({
                if target.is_empty() {
                    None
                } else {
                    Some(target.as_str())
                }
            });
            match who {
                Some(id) => {
                    self.cache.mark_dirty(id);
                    // 只标目标矩形（不是整窗）：布局后 `mark_moved` 会把所有
                    // 位置变化的节点用"旧 ∪ 新"补进脏区。
                    // 滚动这类"只有目标子树在动"的场景因此不再触发整窗重绘。
                    // 目标还没有有效矩形（新节点/零尺寸）时退回整窗，避免漏画。
                    if self.rect_of(id).is_none_or(|r| r.is_empty()) {
                        self.dirty = DirtyRegion::full();
                    } else {
                        self.invalidate(id);
                    }
                }
                None => self.dirty = DirtyRegion::full(),
            }
        } else if merged.needs_redraw() && !target.is_empty() {
            // `Redraw` 也必须落到脏区：`dispatch_to`（RPC / 自动化）直接返回
            // 这个结果 —— 不标脏的话控件状态变了、屏幕却不刷新。
            self.invalidate(&target);
        }
        let command_generation = self.command_generation;
        self.pending.extend(
            std::mem::take(&mut ctx.commands)
                .into_iter()
                .map(|command| PendingCommand::untracked(command, command_generation)),
        );

        // 组件请求的 IME 候选窗位置：留给应用层下一帧落实。
        // 文本提交/失焦会显式清除旧请求；不能把“没有新请求”误当成保留旧坐标。
        if let Some(pos) = ctx.ime_candidate {
            self.pending_ime = Some(pos);
            self.pending_ime_owner = Some(
                self.popup_id_owning_target(&target)
                    .map(|id| PopupFocusOwner::Popup(id.to_string()))
                    .unwrap_or(PopupFocusOwner::Main),
            );
        } else if ctx.ime_candidate_cleared {
            self.clear_pending_ime();
        }

        if followups {
            if let Some(want) = ctx.focus_request.clone() {
                let source = ctx.focus_source.unwrap_or(FocusSource::Programmatic);
                let _ = self.set_focus_with_source(Some(want), source);
            }

            // 组件在事件里提交的浮层请求：到这里才真正构造 + 挂载。
            // 工厂已经拿到了需要的数据，此时再调用不会与 `&mut tree` 冲突。
            // 先关、后开：同一次分发里同时要求关与开时，
            // 先执行关能避免"新浮层被旧请求关掉"。
            for id in std::mem::take(&mut ctx.close_popup_requests) {
                self.close_popup(&id);
            }
            let popup_requests = ctx.take_popup_requests();
            if self.in_focus_change {
                self.deferred_popup_requests
                    .extend(popup_requests.into_iter().map(|(request, anchor_owner)| {
                        PendingPopupOpen {
                            request,
                            anchor_owner,
                        }
                    }));
            } else {
                for (req, anchor_owner) in popup_requests {
                    let widget = (req.factory)();
                    self.push_popup(widget, req.anchor, req.modal, anchor_owner);
                }
            }
        }
        // 组件请求的属性动画：交给 `animate()`。节点取本次命中的 `ctx.target`（空则 None）。
        if !ctx.anim_requests.is_empty() {
            let node = if target.is_empty() {
                None
            } else {
                Some(target.clone())
            };
            for (key, anim) in std::mem::take(&mut ctx.anim_requests) {
                self.animate(key, anim, node.as_deref());
            }
        }
        // 目标节点的语义面可能在这次事件里变了：登记到待检查集合，
        // 下一次 refresh_semantics 会比对哈希并决定是否 bump。
        // 已登记过就不必再克隆：高频 MouseMove 的同一目标会反复走到这里。
        if !target.is_empty() && !self.pending_semantic.contains(&target) {
            self.pending_semantic.insert(target.clone());
        }
        // 冒泡阶段请求重排的祖先（典型：ScrollView 处理子区域滚轮）也会
        // 改变自身语义，不能只检查命中的子目标。
        if let Some(id) = self.relayout_from.clone() {
            if !id.is_empty() && !self.pending_semantic.contains(&id) {
                self.pending_semantic.insert(id);
            }
        }

        let capture_pointer = ctx.pointer_id.unwrap_or(PointerId::MOUSE);
        let capture_kind = ctx.pointer_kind;
        let capture_button = ctx.pointer_button.or_else(|| {
            (capture_pointer == PointerId::MOUSE)
                .then_some(self.pointer_button)
                .flatten()
        });
        match ctx.pointer_capture.take() {
            Some(PointerCapture::Capture(id)) => {
                // 路径在捕获时就解析好，后续 MouseMove 不再查找、不再分配。
                // 非法目标（已关闭浮层/关闭子树/禁用节点）必须拒绝，不能留下
                // 一个永远收不到有效目标事件、却会拦截其他命中的悬空捕获。
                if let Some(cap) =
                    self.resolve_capture(&id, capture_pointer, capture_kind, capture_button)
                {
                    if self.capture_is_valid(&cap) {
                        self.set_capture(cap);
                    } else {
                        self.clear_pointer_capture_lost_for(capture_pointer);
                    }
                } else {
                    self.clear_pointer_capture_lost_for(capture_pointer);
                }
            }
            Some(PointerCapture::Release) => {
                // 只允许当前事件的目标释放自己的捕获；冒泡链上的祖先或其他
                // 控件不能误放别人的拖拽。
                if self
                    .capture_for(capture_pointer)
                    .is_some_and(|cap| cap.target == target)
                {
                    self.clear_pointer_capture_for(capture_pointer);
                }
            }
            None => {}
        }

        // 控件请求发起拖放：同一时刻只允许一个会话；已有会话时忽略新请求，
        // 源控件仍会收到自己的捕获回调，不会出现两个手势争抢指针。
        if let Some(payload) = ctx.drag_start.take() {
            if self.drag.is_none() {
                let pointer = capture_pointer;
                let pos = self.pointer_pos.unwrap_or_else(|| Pos::new(0.0, 0.0));
                self.drag = Some(DragSession {
                    pointer,
                    button: capture_button,
                    payload: payload.clone(),
                    source: target.clone(),
                    target: None,
                });
                let _ = self.dispatch_to(&target, &UiEvent::DragStart { payload, pos });
                // 手势起点可能已经在某个目标上（例如从列表拖到同一行的
                // 放置区）：立刻做一次协商，目标不必等到第一次 Move 才
                // 收到 Enter/Over。
                merged = merged.merge(self.update_drag_target(pos, false));
            }
        }

        // 归还 `EventCtx::target` 的容量，供下一次派发复用。
        // 空目标（广播事件）不覆盖当前缓冲。
        if !target.is_empty() {
            self.target_buf = target;
        }

        merged
    }

    /// 上一次 Tick 广播时**声明需要心跳的节点数**。
    ///
    /// `run_loop` 用它选 Tick 节拍：`> 0` 就说明"即使没有事件也有人要帧"。
    pub fn tick_subscribers(&self) -> usize {
        self.tick_subscribers
    }

    fn dispatch_broadcast(&mut self, event: &UiEvent) -> EventResult {
        let mut ctx = self.event_ctx_for(event);
        ctx.phase = EventPhase::Target;
        let mut acc = EventResult::Ignored;
        let mut rects = std::mem::take(&mut self.broadcast_rects);
        rects.clear();
        let mut subs = 0usize;
        let mut relayout_nodes = Vec::new();
        broadcast(
            self.root.as_mut(),
            &mut ctx,
            event,
            &mut acc,
            &mut rects,
            &mut subs,
            &mut relayout_nodes,
        );
        for popup in self.popups.iter_mut() {
            broadcast(
                popup.widget.as_mut(),
                &mut ctx,
                event,
                &mut acc,
                &mut rects,
                &mut subs,
                &mut relayout_nodes,
            );
        }
        for id in &relayout_nodes {
            self.cache.mark_dirty(id);
        }
        if matches!(event, UiEvent::Tick) {
            // **广播之后**才写入：`wants_tick()` 是组件在本次分发后的意愿。
            self.tick_subscribers = subs;
        }
        self.broadcast_rects = rects;
        let result = self.finish_dispatch(ctx, acc);
        if result.needs_relayout() {
            // 广播没有单一命中目标：把所有返回 Relayout 的节点矩形都补进脏区，
            // 而不是只标第一个请求者或整窗。
            let rects = std::mem::take(&mut self.broadcast_rects);
            if rects.is_empty() {
                self.invalidate_all();
            } else {
                for rect in &rects {
                    self.add_dirty_rect(*rect);
                }
            }
            self.broadcast_rects = rects;
            self.broadcast_rects.clear();
        }
        result
    }
    /// 取出并处理命令队列。
    ///
    /// - `Command::Node`：框架自己路由成一条 `UiEvent::Action` 投递给目标节点；
    /// - `Command::App`：原样返回给调用方（应用层），框架不解释。
    ///
    /// 返回的只有 App 级命令。Node 级命令可能级联产生新命令，
    /// 这里用固定轮数上限防止组件互相触发形成死循环。
    ///
    /// 树替换（[`Self::replace_root`]）会作废旧树尚未消费的命令；本方法只处理
    /// 当前命令代际。旧代 `Command::Node` 也不会再触发级联。
    pub fn drain_commands(&mut self) -> Vec<crate::command::Command> {
        self.drain_commands_for_runtime()
            .into_iter()
            .filter(|command| !command.is_cancelled())
            .map(DrainedCommand::into_command)
            .collect()
    }

    /// Like [`Self::drain_commands`], but keeps each timer command's
    /// cancellation guard attached until the runtime is ready to dispatch it.
    ///
    /// This is intentionally runtime-facing rather than general API: a Host can
    /// cancel a shared token while handling one command, so cancellation must be
    /// re-checked immediately before every subsequent `Host::command` call.
    ///
    /// Commands left over from a replaced root generation are discarded,
    /// including stale `Command::Node` entries and any cascade they would trigger.
    #[doc(hidden)]
    pub fn drain_commands_for_runtime(&mut self) -> Vec<DrainedCommand> {
        let mut app_commands = Vec::new();
        for _round in 0..8 {
            if self.pending.is_empty() {
                break;
            }
            let batch = std::mem::take(&mut self.pending);
            for pending in batch {
                if pending.generation != self.command_generation || pending.is_cancelled() {
                    continue;
                }
                match pending.command {
                    crate::command::Command::Node {
                        target,
                        action,
                        args,
                    } => {
                        let _ = self.dispatch_to(&target, &UiEvent::Action { name: action, args });
                    }
                    command => app_commands.push(DrainedCommand {
                        command,
                        cancel: pending.cancel,
                    }),
                }
            }
        }
        app_commands
    }

    /// 导出 Inspector 使用的扁平控件树。
    ///
    /// 遍历顺序与 [`Self::debug_query_nodes`] 一致：主树前序，随后按可见浮层的
    /// z-order 从底到顶。关闭或隐藏节点及其整棵子树会被跳过。返回的节点带父 id，
    /// 调用方可以据此重建父链，而不必再次全树搜索。
    ///
    /// `label` 复用语义树快照的脱敏规则：敏感节点固定为 `<redacted>`；
    /// value / description / state / props 永远不会进入本结果。
    ///
    /// 本方法只读，不修改焦点、脏区、布局请求、IME 候选点或浮层 generation。
    pub fn debug_inspect_nodes(&self, limit: usize) -> Vec<DebugInspectNode> {
        #[allow(clippy::too_many_arguments)]
        fn walk<'a>(
            node: &'a dyn Widget,
            focus: Option<&str>,
            origin: &DebugNodeOrigin,
            depth: u16,
            parent: Option<&str>,
            ancestors: &mut Vec<&'a dyn Widget>,
            rect_override: Option<Rect>,
            inherited_clip: Option<Rect>,
            viewport: Rect,
            limit: usize,
            out: &mut Vec<DebugInspectNode>,
        ) {
            if out.len() >= limit || !node_is_visible(node) {
                return;
            }
            let mut semantics = decorate_semantics(node.id(), node.semantics(), ancestors);
            let sensitive = semantics.sensitive;
            let label = if sensitive {
                "<redacted>".to_string()
            } else {
                semantics.label.clone()
            };
            // 不保留 value/description/state/props 的副本，离开本帧后它们随
            // `semantics` 一起释放。
            semantics.label.clear();
            semantics.value.clear();
            semantics.description.clear();
            semantics.state = crate::json::Json::Null;
            semantics.props.clear();

            let rect = rect_override.unwrap_or_else(|| node.rect());
            let clip = node.clip();
            // 与 `rebuild_indices` 同构：祖先 clip、自身 clip、逐子 clip 都参与
            // 可见性计算，否则嵌套滚动容器里的节点会被误报为可见。
            let effective_clip = match (inherited_clip, clip) {
                (Some(a), Some(b)) => Some(a.intersect(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
            let visible_rect = rect
                .intersect(effective_clip.unwrap_or(viewport))
                .intersect(viewport);
            out.push(DebugInspectNode {
                id: node.id().to_string(),
                role: node.role().as_str().to_string(),
                label,
                rect,
                visible_rect,
                clip,
                depth,
                parent: parent.map(str::to_string),
                focused: focus == Some(node.id()),
                focusable: node.focusable(),
                open: true,
                sensitive,
                origin: origin.clone(),
            });
            if out.len() >= limit {
                return;
            }

            ancestors.push(node);
            for child in node.children() {
                let child_rect = child.rect();
                let extra = node
                    .children_clip(child_rect)
                    .map(|clip| clip.intersect(rect));
                let child_inherited = match (effective_clip, extra) {
                    (Some(a), Some(b)) => Some(a.intersect(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                };
                walk(
                    child.as_ref(),
                    focus,
                    origin,
                    depth.saturating_add(1),
                    Some(node.id()),
                    ancestors,
                    None,
                    child_inherited,
                    viewport,
                    limit,
                    out,
                );
                if out.len() >= limit {
                    break;
                }
            }
            ancestors.pop();
        }

        let limit = limit.min(DEBUG_INSPECT_MAX_NODES);
        let mut out = Vec::new();
        if limit == 0 {
            return out;
        }
        let viewport = Rect::new(0.0, 0.0, self.viewport.w.max(0.0), self.viewport.h.max(0.0));
        let focus = self.focus.as_deref();
        walk(
            self.root.as_ref(),
            focus,
            &DebugNodeOrigin::Main,
            0,
            None,
            &mut Vec::new(),
            None,
            None,
            viewport,
            limit,
            &mut out,
        );
        for (z_index, popup) in self
            .popups
            .iter()
            .filter(|popup| popup_is_visible(popup))
            .enumerate()
        {
            if out.len() >= limit {
                break;
            }
            let origin = DebugNodeOrigin::Popup {
                id: popup.id.clone(),
                z_index: z_index as u32,
            };
            walk(
                popup.widget.as_ref(),
                focus,
                &origin,
                0,
                None,
                &mut Vec::new(),
                Some(popup.rect),
                None,
                viewport,
                limit,
                &mut out,
            );
        }
        out
    }

    /// 在完整控件树上执行只读调试查询。
    ///
    /// 遍历顺序固定为：主树前序深度优先，然后按可见浮层的 z-order（从底到顶）
    /// 依次遍历各浮层子树。关闭或隐藏节点及其整棵子树会被跳过。结果受
    /// `query.limit` 与调用方 `limit` 的较小值限制，
    /// 且最终不超过 [`DEBUG_QUERY_MAX_LIMIT`]；`limit == 0` 返回空结果。
    ///
    /// 敏感节点的 `value` 在匹配前替换为与语义树快照相同的 `<redacted>`，
    /// 因此调用方无法通过查询是否命中推断真实值。返回的 [`DebugNodeRef`] 也不含
    /// 任何可脱敏载荷字段。
    ///
    /// 本方法不修改焦点、脏区、布局请求、IME 候选点或浮层 generation。
    pub fn debug_query_nodes(
        &self,
        query: &crate::query::Query,
        limit: usize,
    ) -> Vec<DebugNodeRef> {
        self.debug_query_nodes_with_budget(query, limit, DEBUG_QUERY_MAX_VISITED)
            .0
    }

    fn debug_query_nodes_with_budget(
        &self,
        query: &crate::query::Query,
        limit: usize,
        visited_budget: usize,
    ) -> (Vec<DebugNodeRef>, usize) {
        #[allow(clippy::too_many_arguments)]
        fn walk<'a>(
            node: &'a dyn Widget,
            focus: Option<&str>,
            origin: &DebugNodeOrigin,
            ancestors: &mut Vec<&'a dyn Widget>,
            query: &crate::query::Query,
            limit: usize,
            rect_override: Option<Rect>,
            out: &mut Vec<DebugNodeRef>,
            visited: &mut usize,
            visited_budget: usize,
        ) {
            if out.len() >= limit || *visited >= visited_budget {
                return;
            }
            if !node_is_visible(node) {
                return;
            }
            *visited = visited.saturating_add(1);

            let mut semantics = decorate_semantics(node.id(), node.semantics(), ancestors);
            semantics.role = node.role();
            if semantics.sensitive {
                semantics.value = "<redacted>".to_string();
                semantics.description = "<redacted>".to_string();
                semantics.state = crate::json::Json::obj();
                semantics.props.clear();
            }

            if query.matches(node.id(), &semantics) {
                out.push(DebugNodeRef {
                    id: node.id().to_string(),
                    role: node.role().as_str().to_string(),
                    rect: rect_override.unwrap_or_else(|| node.rect()),
                    focused: focus == Some(node.id()),
                    sensitive: semantics.sensitive,
                    origin: origin.clone(),
                });
            }
            if out.len() >= limit {
                return;
            }

            ancestors.push(node);
            for child in node.children() {
                if !node_is_visible(child.as_ref()) {
                    continue;
                }
                walk(
                    child.as_ref(),
                    focus,
                    origin,
                    ancestors,
                    query,
                    limit,
                    None,
                    out,
                    visited,
                    visited_budget,
                );
                if out.len() >= limit || *visited >= visited_budget {
                    break;
                }
            }
            ancestors.pop();
        }

        let limit = query
            .limit
            .map_or(limit, |query_limit| query_limit.min(limit))
            .min(DEBUG_QUERY_MAX_LIMIT);
        let mut out = Vec::new();
        let mut visited = 0;
        if limit == 0 {
            return (out, visited);
        }

        let focus = self.focus.as_deref();
        walk(
            self.root.as_ref(),
            focus,
            &DebugNodeOrigin::Main,
            &mut Vec::new(),
            query,
            limit,
            None,
            &mut out,
            &mut visited,
            visited_budget,
        );
        for (z_index, popup) in self
            .popups
            .iter()
            .filter(|popup| popup_is_visible(popup))
            .enumerate()
        {
            if out.len() >= limit || visited >= visited_budget {
                break;
            }
            let origin = DebugNodeOrigin::Popup {
                id: popup.id.clone(),
                z_index: z_index as u32,
            };
            walk(
                popup.widget.as_ref(),
                focus,
                &origin,
                &mut Vec::new(),
                query,
                limit,
                Some(popup.rect),
                &mut out,
                &mut visited,
                visited_budget,
            );
        }
        (out, visited)
    }

    /// 导出语义树为 JSON（RPC get_tree 的返回体）。
    ///
    /// 形状与 [NodeInfo] 一致：id / role / rect / focused / label / value /
    /// description / actions / props / state / required / invalid / children，
    /// 外部工具可以直接消费。
    pub fn snapshot_json(&self) -> crate::json::Json {
        fn node_json<'a>(
            node: &'a dyn Widget,
            focus: Option<&str>,
            ancestors: &mut Vec<&'a dyn Widget>,
        ) -> crate::json::Json {
            use crate::json::Json;
            let rect = node.rect();
            let sem = decorate_semantics(node.id(), node.semantics(), ancestors);
            let sensitive = sem.sensitive;

            let mut props = Json::obj();
            if !sensitive {
                for (k, v) in &sem.props {
                    props = props.set(k, v.clone());
                }
            }
            let value = if sensitive {
                "<redacted>".to_string()
            } else {
                sem.value.clone()
            };
            let description = if sensitive {
                "<redacted>".to_string()
            } else {
                sem.description.clone()
            };
            let state = if sensitive {
                Json::obj()
            } else {
                sem.state.clone()
            };

            ancestors.push(node);
            let children = Json::Arr(if node_is_visible(node) {
                node.children()
                    .iter()
                    .filter(|c| node_is_visible(c.as_ref()))
                    .map(|c| node_json(c.as_ref(), focus, ancestors))
                    .collect()
            } else {
                Vec::new()
            });
            ancestors.pop();

            Json::obj()
                .set("id", node.id())
                .set("role", node.role().as_str())
                .set(
                    "rect",
                    Json::obj()
                        .set("x", rect.x)
                        .set("y", rect.y)
                        .set("w", rect.w)
                        .set("h", rect.h),
                )
                .set("focused", focus == Some(node.id()))
                .set("label", sem.label.clone())
                .set("value", value)
                .set("description", description)
                .set(
                    "actions",
                    Json::Arr(sem.actions.iter().map(|a| a.to_json()).collect()),
                )
                .set("props", props)
                .set("state", state)
                .set("sensitive", sensitive)
                .set("revision", node.revision())
                .set("disabled", sem.disabled)
                .set(
                    "required",
                    match sem.required {
                        Some(value) => Json::Bool(value),
                        None => Json::Null,
                    },
                )
                .set(
                    "invalid",
                    match sem.invalid {
                        Some(value) => Json::Bool(value),
                        None => Json::Null,
                    },
                )
                .set("children", children)
        }
        // **浮层单独一列 `popups`**，不混进 `children`：
        // 已有消费者按 `children` 遍历树节点，混进去会让它们以为菜单是普通子控件
        //（缩进、命中、无障碍层级全乱）。RPC 侧按 `popups` 取值即可看到菜单项。
        let popups = crate::json::Json::Arr(
            self.popups
                .iter()
                .filter(|p| popup_is_visible(p))
                .map(|p| {
                    let mut j =
                        node_json(p.widget.as_ref(), self.focus.as_deref(), &mut Vec::new());
                    j = j.set("modal", p.modal);
                    j
                })
                .collect(),
        );
        node_json(self.root.as_ref(), self.focus.as_deref(), &mut Vec::new()).set("popups", popups)
    }

    /// 显式开启或关闭 action/event trace。
    ///
    /// 默认关闭。开启时分配固定容量为 128 的环形缓冲；重复开启不会重置已有
    /// trace。关闭会释放缓冲并停止记录，再次开启从空 trace 开始。
    ///
    /// **`UiEvent::Tick` 是宿主心跳，不记录。** 有动画订阅者时 Tick 每 16ms
    /// 到达一次，若写入 128 条环形缓冲会在约 2 秒内把真实输入/action 冲掉。
    /// Tick 心跳请改看调试快照的 `debug.ticks` / `tree.tickSubscribers`。
    pub fn debug_set_trace_enabled(&mut self, enabled: bool) {
        if enabled {
            if self.debug_trace.is_none() {
                self.debug_trace = Some(DebugTraceState::new());
            }
        } else {
            self.debug_trace = None;
        }
    }

    /// 当前是否开启 action/event trace。
    pub fn debug_trace_enabled(&self) -> bool {
        self.debug_trace.is_some()
    }

    /// 清空已采集的 action/event trace，并重置序号与 dropped。
    ///
    /// 关闭状态下调用是幂等 no-op；开启状态下保留已分配的固定容量。
    pub fn debug_clear_trace(&mut self) {
        if let Some(state) = self.debug_trace.as_mut() {
            state.clear();
        }
    }

    /// 返回只读 action/event trace JSON。
    ///
    /// 关闭时 `entries` 恒为空，`capacity` 为 0。启用后每条记录只含事件类别、
    /// 目标 id、可选 action 名、结果 flags、命令数量、前后焦点与快捷键命中
    /// 诊断；快捷键命令只保留身份字段，不会记录 Text/Composition 内容、动作
    /// args 或任何 Semantics value/description，也不记录宿主心跳 `UiEvent::Tick`。
    pub fn debug_trace_json(&self) -> crate::json::Json {
        use crate::json::Json;

        let Some(state) = self.debug_trace.as_ref() else {
            return Json::obj()
                .set("enabled", false)
                .set("capacity", 0usize)
                .set("entryCount", 0usize)
                .set("dropped", 0u64)
                .set("entries", Json::Arr(Vec::new()));
        };
        let optional_string = |value: Option<&str>| match value {
            Some(value) => Json::from(value),
            None => Json::Null,
        };
        let entries = state
            .entries
            .iter()
            .map(|entry| {
                Json::obj()
                    .set("sequence", entry.sequence)
                    .set("category", entry.category)
                    .set("target", optional_string(entry.target.as_deref()))
                    .set("actionName", optional_string(entry.action_name.as_deref()))
                    .set(
                        "result",
                        Json::obj()
                            .set("handled", entry.result.is_handled())
                            .set("redraw", entry.result.needs_redraw())
                            .set("relayout", entry.result.needs_relayout()),
                    )
                    .set("commandCount", entry.command_count)
                    .set(
                        "focusBefore",
                        optional_string(entry.focus_before.as_deref()),
                    )
                    .set("focusAfter", optional_string(entry.focus_after.as_deref()))
                    .set(
                        "focusChanged",
                        entry.focus_before.as_deref() != entry.focus_after.as_deref(),
                    )
                    .set(
                        "shortcut",
                        match &entry.shortcut {
                            Some(shortcut) => Json::obj()
                                .set("index", shortcut.index)
                                .set("binding", shortcut.binding.clone())
                                .set("repeat", shortcut.repeat)
                                .set("dispatched", shortcut.dispatched)
                                .set(
                                    "suppressedReason",
                                    shortcut
                                        .suppressed_reason
                                        .map(Json::from)
                                        .unwrap_or(Json::Null),
                                )
                                .set("command", shortcut.command.clone()),
                            None => Json::Null,
                        },
                    )
            })
            .collect();
        Json::obj()
            .set("enabled", true)
            .set("capacity", state.capacity)
            .set("entryCount", state.entries.len())
            .set("dropped", state.dropped)
            .set("entries", Json::Arr(entries))
    }

    /// 返回最近 `limit` 条脱敏 action/event 摘要。
    ///
    /// 这是只读 API，不启停 trace、不改变序号或 dropped；未启用时返回空摘要。
    /// 摘要不包含 `target`、动作 args、Text/Composition 内容或任何 Semantics
    /// label/value/description，供 Inspector 时间线按需调用，不进入 dispatch 热路径。
    pub fn debug_trace_summary(&self, limit: usize) -> DebugTraceSummary {
        let Some(state) = self.debug_trace.as_ref() else {
            return DebugTraceSummary::default();
        };
        let start = state
            .entries
            .len()
            .saturating_sub(limit.min(state.entries.len()));
        let entries = state
            .entries
            .iter()
            .skip(start)
            .map(|entry| DebugTraceEntrySummary {
                sequence: entry.sequence,
                category: entry.category,
                action_name: entry.action_name.clone(),
                focus_changed: entry.focus_before.as_deref() != entry.focus_after.as_deref(),
                command_count: entry.command_count,
            })
            .collect();
        DebugTraceSummary {
            enabled: true,
            capacity: state.capacity,
            entry_count: state.entries.len(),
            dropped: state.dropped,
            entries,
        }
    }

    fn record_debug_trace(
        &mut self,
        event: &UiEvent,
        focus_before: Option<String>,
        commands_before: usize,
        result: EventResult,
        shortcut: Option<ShortcutDispatch>,
    ) {
        let target = (!self.target_buf.is_empty()).then(|| self.target_buf.clone());
        let action_name = match event {
            UiEvent::Action { name, .. } => Some(name.clone()),
            _ => None,
        };
        let shortcut = shortcut.and_then(|dispatch| {
            let shortcut = self.shortcuts.get(dispatch.index)?;
            Some(DebugShortcutTrace {
                index: dispatch.index,
                binding: shortcut.to_string(),
                repeat: shortcut.repeats(),
                dispatched: dispatch.dispatched,
                suppressed_reason: dispatch.suppressed_reason.map(ShortcutSuppression::as_str),
                command: command_identity_json(shortcut.command()),
            })
        });
        let entry = DebugTraceEntry {
            sequence: 0,
            category: debug_event_category(event),
            target,
            action_name,
            result,
            command_count: self.pending.len().saturating_sub(commands_before),
            focus_before,
            focus_after: self.focus.clone(),
            shortcut,
        };
        if let Some(state) = self.debug_trace.as_mut() {
            state.push(entry);
        }
    }

    /// 导出只读开发者调试快照。
    ///
    /// 这个接口只供 CLI、测试和调试面板按需调用，不在 dispatch/layout/render
    /// 热路径内执行；调用本身不改变焦点、悬停、脏区、布局缓存、pending IME、
    /// capture 或原生浮层 generation。`nativeStack.generation` 因此表示最近一次
    /// 已提交的 generation，读取快照不会推进它。
    ///
    /// 字段采用与现有 JSON 协议一致的 camelCase 风格。`dirty.area` 是显式脏
    /// 矩形面积之和；`dirty.full == true` 时按当前 viewport 面积报告整窗
    /// 重绘面积（此时 `rectCount` 仍为 0，`DirtyRegion` 不保存矩形列表）。
    ///
    /// `actionTrace` 始终是只读字段；只有显式调用
    /// [`Self::debug_set_trace_enabled`] 后才会分配缓冲并记录条目。默认关闭
    /// 时普通 `dispatch` 的分配与状态写入不变。
    ///
    /// `shortcuts` 按注册顺序导出
    /// `{ index, binding, key, modifiers, repeat, command }`；`modifiers` 使用
    /// 固定小写顺序 `ctrl+shift+alt`（无修饰键时为空串），`binding` 使用同一
    /// 顺序的展示标签（如 `Ctrl+Shift+Alt+P`）。`shortcutConflicts` 按
    /// first、second 下标升序导出，`binding` / `firstBinding` 都指向较早注册的
    /// 绑定。命令对象只含身份字段（`name` 或 `target`/`action`），参数不进入
    /// 调试快照，避免把应用数据带进诊断面。`actionTrace.entries[*].shortcut`
    /// 使用同一脱敏命令身份，未走到快捷键兜底时为 `null`。
    /// 后端接线只需在控制面显式调用本方法，不应每帧自动序列化。
    pub fn debug_snapshot_json(&self) -> crate::json::Json {
        use crate::json::Json;

        let rect_json = |rect: Rect| {
            Json::obj()
                .set("x", rect.x)
                .set("y", rect.y)
                .set("w", rect.w)
                .set("h", rect.h)
        };
        let optional_string = |value: Option<&str>| match value {
            Some(value) => Json::from(value),
            None => Json::Null,
        };
        let focus_owner_json = |owner: &PopupFocusOwner| match owner {
            PopupFocusOwner::Main => Json::obj().set("kind", "main"),
            PopupFocusOwner::Popup(id) => Json::obj().set("kind", "popup").set("id", id.clone()),
        };
        let pointer_owner_json = |owner: &PopupPointerOwner| match owner {
            PopupPointerOwner::Main => Json::obj().set("kind", "main"),
            PopupPointerOwner::Popup(id) => Json::obj().set("kind", "popup").set("id", id.clone()),
            PopupPointerOwner::Lost => Json::obj().set("kind", "lost"),
        };
        let modifiers_label = |modifiers: crate::event::Modifiers| {
            let mut labels = Vec::new();
            if modifiers.ctrl {
                labels.push("ctrl");
            }
            if modifiers.shift {
                labels.push("shift");
            }
            if modifiers.alt {
                labels.push("alt");
            }
            labels.join("+")
        };
        let viewport = self.viewport();
        let dirty = self.dirty();
        let dirty_area = if dirty.is_full() {
            viewport.w.max(0.0) as f64 * viewport.h.max(0.0) as f64
        } else {
            dirty
                .rects()
                .iter()
                .map(|rect| rect.w.max(0.0) as f64 * rect.h.max(0.0) as f64)
                .sum()
        };
        let visible_layers = self.collect_visible_popup_layers();
        let native_layers = visible_layers.as_deref().unwrap_or(&[]);
        let modal_present = native_layers.iter().any(|layer| layer.modal);
        let focus_owner = self.native_popup_focus_owner(native_layers);
        let pointer_owner = self.native_popup_pointer_owner(native_layers, modal_present);
        let ime_owner = self
            .native_popup_ime_anchor(native_layers, &focus_owner)
            .map(|anchor| anchor.owner);
        let focused_popup = self
            .focus
            .as_deref()
            .and_then(|focus| self.popup_id_owning_target(focus));
        // `z` 是**打开浮层**在开启顺序中的序号（0 最底）；关闭但保留到
        // 下一次输入 sweep 的浮层被过滤，不占序号。与查询的 z_index 同源。
        let popups = Json::Arr(
            self.popups
                .iter()
                .filter(|popup| popup_is_visible(popup))
                .enumerate()
                .map(|(z, popup)| {
                    Json::obj()
                        .set("id", popup.id.clone())
                        .set("z", z)
                        .set("native", popup.native)
                        .set("modal", popup.modal)
                        .set("rect", rect_json(popup.rect))
                        .set(
                            "focus",
                            focused_popup.is_some_and(|id| id == popup.id.as_str()),
                        )
                })
                .collect(),
        );
        let (revision_count, revision_max, revision_nonzero) =
            self.debug_semantic_revision_summary();
        let shortcuts = Json::Arr(
            self.shortcuts
                .iter()
                .enumerate()
                .map(|(index, shortcut)| {
                    Json::obj()
                        .set("index", index)
                        .set("binding", shortcut.to_string())
                        .set("key", shortcut.key().to_string())
                        .set("modifiers", modifiers_label(shortcut.modifiers()))
                        .set("repeat", shortcut.repeats())
                        .set("command", command_identity_json(shortcut.command()))
                })
                .collect(),
        );
        let shortcut_conflicts = self.shortcut_conflicts();
        let shortcut_conflicts = Json::Arr(
            shortcut_conflicts
                .iter()
                .map(|conflict| {
                    let first = &self.shortcuts[conflict.first];
                    let second = &self.shortcuts[conflict.second];
                    Json::obj()
                        .set("first", conflict.first)
                        .set("second", conflict.second)
                        .set("binding", first.to_string())
                        .set("firstBinding", first.to_string())
                        .set("secondBinding", second.to_string())
                        .set("key", conflict.key.to_string())
                        .set("modifiers", modifiers_label(conflict.modifiers))
                })
                .collect(),
        );

        Json::obj()
            .set("schemaVersion", 1u16)
            .set(
                "viewport",
                Json::obj()
                    .set("width", viewport.w as f64)
                    .set("height", viewport.h as f64),
            )
            .set("nodeCount", self.node_count())
            .set("focus", optional_string(self.focus.as_deref()))
            .set("hovered", optional_string(self.hovered.as_deref()))
            .set(
                "dirty",
                Json::obj()
                    .set("full", dirty.is_full())
                    .set("rectCount", dirty.len())
                    .set("area", dirty_area),
            )
            .set("popups", popups)
            .set(
                "nativeStack",
                Json::obj()
                    .set("generation", self.native_popup_stack_generation)
                    .set(
                        "available",
                        self.popup_hosting == PopupHosting::NativeWhenClipped
                            && visible_layers.is_some(),
                    )
                    .set(
                        "hosting",
                        match self.popup_hosting {
                            PopupHosting::InWindow => "inWindow",
                            PopupHosting::NativeWhenClipped => "nativeWhenClipped",
                        },
                    )
                    .set("visibleLayerCount", native_layers.len())
                    .set("modalPresent", modal_present)
                    .set("focusOwner", focus_owner_json(&focus_owner))
                    .set("pointerOwner", pointer_owner_json(&pointer_owner))
                    .set(
                        "pointerCaptureLossEpoch",
                        self.pointer_capture_loss_epoch()
                            .map(Json::from)
                            .unwrap_or(Json::Null),
                    )
                    .set(
                        "imeOwner",
                        ime_owner
                            .as_ref()
                            .map(focus_owner_json)
                            .unwrap_or(Json::Null),
                    ),
            )
            .set("actionTrace", self.debug_trace_json())
            .set("shortcuts", shortcuts)
            .set("shortcutConflicts", shortcut_conflicts)
            .set(
                "duplicateIds",
                Json::Arr(self.duplicate_ids().into_iter().map(Json::from).collect()),
            )
            .set(
                "semanticRevision",
                Json::obj()
                    .set("count", revision_count)
                    .set("max", revision_max)
                    .set("nonZero", revision_nonzero),
            )
    }

    /// 汇总语义 revision，只统计主树与当前打开浮层。
    fn debug_semantic_revision_summary(&self) -> (usize, u64, usize) {
        fn walk(
            node: &dyn Widget,
            counters: &HashMap<String, u64>,
            count: &mut usize,
            max: &mut u64,
            nonzero: &mut usize,
        ) {
            if !node_is_visible(node) {
                return;
            }
            let effective = node.revision() + counters.get(node.id()).copied().unwrap_or(0);
            *count += 1;
            *max = (*max).max(effective);
            *nonzero += usize::from(effective != 0);
            for child in node.children() {
                walk(child.as_ref(), counters, count, max, nonzero);
            }
        }

        let mut summary = (0, 0, 0);
        walk(
            self.root.as_ref(),
            &self.rev,
            &mut summary.0,
            &mut summary.1,
            &mut summary.2,
        );
        for popup in &self.popups {
            if popup_is_visible(popup) {
                walk(
                    popup.widget.as_ref(),
                    &self.rev,
                    &mut summary.0,
                    &mut summary.1,
                    &mut summary.2,
                );
            }
        }
        summary
    }

    /// 构造一个公告优先级对应的 live 虚拟节点。
    ///
    /// 节点 id 固定，因此平台层可以在公告文本变化时继续复用同一个无障碍
    /// 节点（读屏器据此把变化识别为同一条 live region 的更新，而不是新控件）。
    fn announcement_node(&self, priority: AnnouncementPriority) -> NodeInfo {
        let latest = self.latest_announcement(priority);
        let label = latest
            .map(|announcement| announcement.text.clone())
            .unwrap_or_default();
        let sequence = latest
            .map(|announcement| announcement.sequence)
            .unwrap_or(0);
        let id = match priority {
            AnnouncementPriority::Polite => ANNOUNCEMENT_POLITE_ID,
            AnnouncementPriority::Assertive => ANNOUNCEMENT_ASSERTIVE_ID,
        };
        let mut semantics = Semantics::default()
            .exposed(true)
            .label(label)
            .live(priority.live_region())
            .prop("kind", "announcement")
            .prop("priority", priority.as_str());
        if sequence > 0 {
            semantics = semantics.state("sequence", sequence);
        }
        NodeInfo {
            id: id.to_string(),
            role: priority.role(),
            rect: Rect::ZERO,
            focused: false,
            semantics,
            active_descendant: None,
            children: Vec::new(),
        }
    }

    /// 导出语义树快照。
    pub fn snapshot(&self) -> NodeInfo {
        fn walk<'a>(
            node: &'a dyn Widget,
            focus: Option<&str>,
            is_root: bool,
            ancestors: &mut Vec<&'a dyn Widget>,
        ) -> NodeInfo {
            let mut semantics = decorate_semantics(node.id(), node.semantics(), ancestors);
            // AccessKit 的 `is_focusable` 以 `Action::Focus` 为准；仅设置
            // `focused` 不会让 UIA 把控件标记为可聚焦。框架的 Tab 顺序已经
            // 用 `Widget::focusable()`，这里把同一个事实补进无障碍动作，
            // 否则讲述人/NVDA 看到的按钮、复选框、滑杆、树容器全是
            // `IsKeyboardFocusable=False`，无法用 UIA 的 SetFocus 进入。
            if node.focusable()
                && !semantics.disabled
                && !semantics.actions.iter().any(|a| a.name == "focus")
            {
                semantics
                    .actions
                    .push(ActionSpec::new("focus", InputKind::None));
            }
            let active_descendant = semantics.active_descendant.clone();
            let mut role = node.role();
            // 树的根就是当前窗口/应用表面。`Flex`/`Stack` 这类容器默认报
            // `panel`，映射到 AccessKit 是 `GenericContainer`；UIA 把它当根时
            // 初始查询能工作，但焦点移到后代后根容器的子节点会整片丢失。
            // 根节点显式报 `window`，与平台对根 provider 的期望一致。
            if is_root && role == Role::PANEL {
                role = Role::WINDOW;
            }
            ancestors.push(node);
            // 隐藏节点整棵子树都不进入语义树；根节点本身仍保留为窗口锚点，
            // 但隐藏根不能继续把可见后代暴露给平台。
            let subtree_visible = node_is_visible(node);
            let mut children: Vec<NodeInfo> = if subtree_visible {
                node.children()
                    .iter()
                    .filter(|c| node_is_visible(c.as_ref()))
                    .map(|c| walk(c.as_ref(), focus, false, ancestors))
                    .collect()
            } else {
                Vec::new()
            };
            // **虚拟化行/项**（表格行、树项…）不是真实 widget，但必须进无障碍树：
            // 否则读屏器进表格念不到任何单元格。它们只在这里出现，不进 `snapshot_json`。
            if subtree_visible {
                children.extend(node.a11y_virtual_children().into_iter().map(|mut info| {
                    info.semantics = decorate_semantics(&info.id, info.semantics, ancestors);
                    info
                }));
            }
            ancestors.pop();
            let mut info = NodeInfo {
                id: node.id().to_string(),
                role,
                rect: node.rect(),
                focused: focus == Some(node.id()),
                semantics,
                active_descendant,
                children,
            };
            // **快照层兜底**：`active_descendant` 只能指向本次快照里真实存在、
            // 且会暴露给无障碍树的节点。控件可能因为虚拟化、滚动或数据刷新
            // 暂时没有目标节点；这类引用必须在进入平台层前清掉，否则 AccessKit
            // 会丢弃属性并打印悬空警告，ARIA 侧也会反复尝试解析一个不存在的 id。
            if let Some(target) = info.active_descendant.clone() {
                let exists = info.children.iter().any(|child| {
                    child
                        .find(&target)
                        .is_some_and(|n| n.semantics.exposed_to_ai)
                });
                if !exists {
                    info.active_descendant = None;
                    info.semantics.active_descendant = None;
                }
            }
            info
        }
        let mut root = walk(
            self.root.as_ref(),
            self.focus.as_deref(),
            true,
            &mut Vec::new(),
        );
        // 浮层也要进语义树：否则外部工具/无障碍看不见菜单里的项。
        // 挂在根节点的 `children` 末尾（与绘制顺序一致：浮层最后画）。
        for popup in self.popups.iter().filter(|p| popup_is_visible(p)) {
            let mut info = walk(
                popup.widget.as_ref(),
                self.focus.as_deref(),
                false,
                &mut Vec::new(),
            );
            // 浮层的布局矩形由 `place_popup` 决定，与 `node.rect()` 可能不一致：
            // 语义树里必须报**真正绘制/命中**的矩形，否则外部工具点不中。
            info.rect = popup.rect;
            root.children.push(info);
        }
        // 应用级公告作为根节点下的稳定 live 虚拟节点暴露。只在有公告时出现：
        // 空 live region 对用户没有意义，也会让所有既有快照测试凭空多两个节点。
        // id 冲突时跳过而不是产生重复 id（用户控件占用保留 id 属于配置错误）。
        if !self.announcements.is_empty() {
            for priority in [
                AnnouncementPriority::Polite,
                AnnouncementPriority::Assertive,
            ] {
                let info = self.announcement_node(priority);
                if root.find(&info.id).is_none() {
                    root.children.push(info);
                }
            }
        }
        root
    }
}

/// 当前调试 trace 可产生的稳定事件类别。
///
/// runtime 诊断包沿用同一份 allowlist，避免脱敏导出把合法类别误置为 `null`。
/// 这是 `#[doc(hidden)]` 的内部协作常量，不属于稳定用户 API。
#[doc(hidden)]
pub const DEBUG_TRACE_CATEGORIES: &[&str] = &[
    "key",
    "keyRepeat",
    "keyUp",
    "text",
    "composition",
    "deleteSurroundingText",
    "replaceTextRange",
    "fileDrop",
    "wheel",
    "scroll",
    "mouseDown",
    "mouseEnter",
    "mouseLeave",
    "mouseUp",
    "mouseMove",
    "pointerDown",
    "pointerMove",
    "pointerUp",
    "pointerCancel",
    "focus",
    "resize",
    "tick",
    "action",
    "setTextSelection",
    "dragStart",
    "dragMove",
    "dragEnter",
    "dragOver",
    "dragLeave",
    "drop",
    "dragEnd",
    // 旧快照和自定义诊断生产者可能使用的泛化类别。
    "event",
];

/// 把 [`UiEvent`] 映射为调试 trace 的稳定类别名。
///
/// `#[doc(hidden)]`：由 [`UiTree`] trace 与诊断包测试共享，不承诺作为用户 API。
#[doc(hidden)]
pub fn debug_event_category(event: &UiEvent) -> &'static str {
    match event {
        UiEvent::Key { .. } => "key",
        UiEvent::KeyRepeat { .. } => "keyRepeat",
        UiEvent::KeyUp { .. } => "keyUp",
        UiEvent::Text(_) => "text",
        UiEvent::Compose(_) | UiEvent::ComposeSnapshot(_) => "composition",
        UiEvent::DeleteSurroundingText(_) => "deleteSurroundingText",
        UiEvent::ReplaceTextRange(_) => "replaceTextRange",
        UiEvent::FileDrop { .. } => "fileDrop",
        UiEvent::Wheel { .. } => "wheel",
        UiEvent::Scroll { .. } => "scroll",
        UiEvent::MouseDown { .. } => "mouseDown",
        UiEvent::MouseEnter => "mouseEnter",
        UiEvent::MouseLeave => "mouseLeave",
        UiEvent::MouseUp { .. } => "mouseUp",
        UiEvent::MouseMove { .. } => "mouseMove",
        UiEvent::PointerDown { .. } => "pointerDown",
        UiEvent::PointerMove { .. } => "pointerMove",
        UiEvent::PointerUp { .. } => "pointerUp",
        UiEvent::PointerCancel { .. } => "pointerCancel",
        UiEvent::Focus(_) => "focus",
        UiEvent::Resize => "resize",
        UiEvent::Tick => "tick",
        UiEvent::Action { .. } => "action",
        UiEvent::SetTextSelection { .. } => "setTextSelection",
        UiEvent::DragStart { .. } => "dragStart",
        UiEvent::DragMove { .. } => "dragMove",
        UiEvent::DragEnter { .. } => "dragEnter",
        UiEvent::DragOver { .. } => "dragOver",
        UiEvent::DragLeave { .. } => "dragLeave",
        UiEvent::Drop { .. } => "drop",
        UiEvent::DragEnd { .. } => "dragEnd",
    }
}

/// 是否把该事件写入调试 trace。
///
/// Tick 是自动心跳而非用户行为；记录它会在秒级内冲掉真实 action。
/// MouseMove 虽然高频但由用户驱动，仍保留用于排查命中/悬停问题。
fn debug_trace_captures(event: &UiEvent) -> bool {
    !matches!(event, UiEvent::Tick)
}

/// 命令的脱敏身份投影；绝不包含 `Command::args`。
fn command_identity_json(command: &crate::command::Command) -> crate::json::Json {
    use crate::json::Json;

    match command {
        crate::command::Command::Node { target, action, .. } => Json::obj()
            .set("kind", "node")
            .set("target", target.clone())
            .set("action", action.clone()),
        crate::command::Command::App { name, .. } => {
            Json::obj().set("kind", "app").set("name", name.clone())
        }
    }
}

/// 依次应用直接父节点与更远祖先的语义装饰。
///
/// 顺序：直接父节点 → 近祖先 → 远祖先。每个装饰器只填充空字段，
/// 因此显式语义优先于近祖先，近祖先优先于远祖先。
fn decorate_semantics(id: &str, mut semantics: Semantics, ancestors: &[&dyn Widget]) -> Semantics {
    if let Some(parent) = ancestors.last() {
        semantics = parent.decorate_child_semantics(id, semantics);
    }
    for ancestor in ancestors.iter().rev().skip(1) {
        semantics = ancestor.decorate_descendant_semantics(id, semantics);
    }
    semantics
}

/// 节点是否同时处于打开且可见状态（参与绘制、命中、焦点与无障碍）。
fn node_is_visible(node: &dyn Widget) -> bool {
    node.is_open() && node.visibility() == Visibility::Visible
}

/// 浮层根节点是否可见；隐藏浮层仍保持打开状态，等待重新显示或显式关闭。
fn popup_is_visible(popup: &Popup) -> bool {
    node_is_visible(popup.widget.as_ref())
}

fn is_finite_non_empty_rect(rect: Rect) -> bool {
    rect.x.is_finite()
        && rect.y.is_finite()
        && rect.w.is_finite()
        && rect.h.is_finite()
        && !rect.is_empty()
}

/// 在给定根树内按 id 查找仍处于打开、可见路径上的控件矩形。
fn resolve_visible_widget_rect(root: &dyn Widget, id: &str) -> Option<Rect> {
    if !node_is_visible(root) {
        return None;
    }
    let path = find_path_in(root, id)?;
    if !path_is_open_in(root, &path) {
        return None;
    }
    let rect = node_at_path_in(root, &path)?.rect();
    is_finite_non_empty_rect(rect).then_some(rect)
}

/// 在真实控件树里找出某个虚拟无障碍节点的父控件 id。
fn find_virtual_parent(node: &dyn Widget, target: &str) -> Option<String> {
    if !node_is_visible(node) {
        return None;
    }
    if let Some(parent) = node.a11y_virtual_parent(target) {
        return Some(parent);
    }
    node.children()
        .iter()
        .find_map(|c| find_virtual_parent(c.as_ref(), target))
}

/// 找出合成 `target` 的容器，并把它的事件翻译成父控件可处理的形式。
fn translate_virtual(
    node: &dyn Widget,
    target: &str,
    event: &UiEvent,
) -> Option<(String, UiEvent)> {
    if !node_is_visible(node) {
        return None;
    }
    if let Some(parent) = node.a11y_virtual_parent(target) {
        return node
            .a11y_virtual_event(target, event)
            .map(|translated| (parent, translated));
    }
    node.children()
        .iter()
        .find_map(|c| translate_virtual(c.as_ref(), target, event))
}

fn focusable_ids(node: &dyn Widget) -> Vec<String> {
    fn walk(node: &dyn Widget, out: &mut Vec<String>) {
        if !node_is_visible(node) || node.is_disabled() {
            return;
        }
        if node.focusable() {
            out.push(node.id().to_string());
        }
        for child in node.children() {
            walk(child.as_ref(), out);
        }
    }

    let mut out = Vec::new();
    walk(node, &mut out);
    out
}

fn node_at_path_in<'a>(root: &'a dyn Widget, path: &[usize]) -> Option<&'a dyn Widget> {
    let mut node = root;
    for &index in path {
        node = node.children().get(index)?.as_ref();
    }
    Some(node)
}

fn path_is_open_in(root: &dyn Widget, path: &[usize]) -> bool {
    if !node_is_visible(root) {
        return false;
    }
    let mut node = root;
    for &index in path {
        let Some(child) = node.children().get(index) else {
            return false;
        };
        if !node_is_visible(child.as_ref()) {
            return false;
        }
        node = child.as_ref();
    }
    true
}

fn widget_identity_available_in(root: &dyn Widget, id: &str) -> bool {
    find_path_in(root, id).is_some_and(|path| {
        path_is_open_in(root, &path)
            && node_at_path_in(root, &path)
                .is_some_and(|node| node.id() == id && !node.is_disabled())
    })
}

/// 事件是否受树级 disabled 门控。
///
/// Hover 类事件（`MouseMove` / `MouseEnter` / `MouseLeave`）**不**在门控内：
/// 禁用控件仍需能显示 Tooltip 来说明禁用原因，控件自身可选择忽略 hover 视效。
/// Focus / Resize / Tick 等生命周期广播同样不受门控。
fn is_disabled_gated_event(event: &UiEvent) -> bool {
    matches!(
        event,
        UiEvent::MouseDown { .. }
            | UiEvent::MouseUp { .. }
            | UiEvent::PointerDown { .. }
            | UiEvent::PointerUp { .. }
            | UiEvent::PointerCancel { .. }
            | UiEvent::Wheel { .. }
            | UiEvent::Scroll { .. }
            | UiEvent::FileDrop { .. }
            | UiEvent::Key { .. }
            | UiEvent::KeyRepeat { .. }
            | UiEvent::KeyUp { .. }
            | UiEvent::Text(_)
            | UiEvent::Compose(_)
            | UiEvent::ComposeSnapshot(_)
            | UiEvent::DeleteSurroundingText(_)
            | UiEvent::ReplaceTextRange(_)
            | UiEvent::Action { .. }
            | UiEvent::Drop { .. }
    )
}

/// 滚动类事件遇到禁用节点时允许继续送达到已启用的祖先（滚动链）。
fn is_scroll_chain_event(event: &UiEvent) -> bool {
    matches!(event, UiEvent::Wheel { .. } | UiEvent::Scroll { .. })
}

/// 返回路径中第一个禁用节点之前的"已启用前缀长度"（以 `path` 元素计）。
///
/// - `None`：根节点自身被禁用，没有任何可接收事件的已启用祖先；
/// - `Some(n)`：`path[..n]` 是禁用节点之前的已启用祖先；`n == path.len()`
///   表示整条路径都未禁用。
fn enabled_path_prefix_before_disabled(root: &dyn Widget, path: &[usize]) -> Option<usize> {
    if root.is_disabled() {
        return None;
    }
    let mut node = root;
    for (depth, &index) in path.iter().enumerate() {
        let Some(child) = node.children().get(index) else {
            return Some(path.len());
        };
        if child.is_disabled() {
            return Some(depth);
        }
        node = child.as_ref();
    }
    Some(path.len())
}

/// 路径（含根与末端）上是否存在禁用节点。
fn path_has_disabled(root: &dyn Widget, path: &[usize]) -> bool {
    enabled_path_prefix_before_disabled(root, path).is_none_or(|prefix| prefix < path.len())
}

fn popup_contains_target(popup: &Popup, id: &str) -> bool {
    popup.id() == id || find_in(popup.widget.as_ref(), id).is_some()
}

fn positional_pos(event: &UiEvent) -> Option<Pos> {
    match event {
        UiEvent::MouseDown { pos, .. }
        | UiEvent::MouseUp { pos, .. }
        | UiEvent::MouseMove { pos }
        | UiEvent::PointerDown { pos, .. }
        | UiEvent::PointerUp { pos, .. }
        | UiEvent::PointerMove { pos, .. }
        | UiEvent::PointerCancel { pos, .. }
        | UiEvent::Wheel { pos, .. }
        | UiEvent::Scroll { pos, .. }
        | UiEvent::FileDrop { pos, .. } => Some(*pos),
        UiEvent::DragStart { pos, .. }
        | UiEvent::DragEnter { pos, .. }
        | UiEvent::DragOver { pos, .. }
        | UiEvent::Drop { pos, .. } => Some(*pos),
        _ => None,
    }
}

/// 按下类事件的（指针身份, 按钮）投影。
fn pointer_down_parts(event: &UiEvent) -> Option<(PointerId, MouseButton)> {
    match event {
        UiEvent::MouseDown { button, .. } => Some((PointerId::MOUSE, *button)),
        UiEvent::PointerDown {
            pointer, button, ..
        } => Some((*pointer, *button)),
        _ => None,
    }
}

/// 抬起类事件的指针身份。
fn pointer_up_pointer(event: &UiEvent) -> Option<PointerId> {
    pointer_up_parts(event).map(|(pointer, _)| pointer)
}

/// 抬起类事件的（指针身份, 按钮）投影。
fn pointer_up_parts(event: &UiEvent) -> Option<(PointerId, MouseButton)> {
    match event {
        UiEvent::MouseUp { button, .. } => Some((PointerId::MOUSE, *button)),
        UiEvent::PointerUp {
            pointer, button, ..
        } => Some((*pointer, *button)),
        _ => None,
    }
}

/// 当前捕获是否接受这次抬起。`None` 表示历史/未知按钮，保持通配兼容。
fn capture_matches_up(cap: &CaptureState, button: MouseButton) -> bool {
    cap.button.is_none_or(|expected| expected == button)
}

fn is_pointer_up_event(event: &UiEvent) -> bool {
    pointer_up_pointer(event).is_some()
}

/// 把事件送进单个控件。
///
/// 声明 [`Widget::accepts_pointer_events`] 的控件直接收到 `Pointer*`；
/// 其余控件收到树翻译出的传统 `Mouse*`，保持既有控件无需修改即可处理
/// 触摸/手写笔/多指针输入。`PointerCancel` 不翻译成 `MouseUp`：传统控件
/// 通过 `pointer_capture_lost` 收尾，避免把手势取消误判为点击完成。
fn deliver_event(node: &mut dyn Widget, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
    if !event.is_pointer_event() || node.accepts_pointer_events() {
        return node.event(ctx, event);
    }
    match event {
        UiEvent::PointerDown {
            pos,
            button,
            modifiers,
            ..
        } => node.event(
            ctx,
            &UiEvent::MouseDown {
                pos: *pos,
                button: *button,
                modifiers: *modifiers,
            },
        ),
        UiEvent::PointerMove { pos, .. } => node.event(ctx, &UiEvent::MouseMove { pos: *pos }),
        UiEvent::PointerUp {
            pos,
            button,
            modifiers,
            ..
        } => node.event(
            ctx,
            &UiEvent::MouseUp {
                pos: *pos,
                button: *button,
                modifiers: *modifiers,
            },
        ),
        UiEvent::PointerCancel { .. } => EventResult::Ignored,
        _ => node.event(ctx, event),
    }
}

fn find_in<'a>(node: &'a dyn Widget, id: &str) -> Option<&'a dyn Widget> {
    if node.id() == id {
        return Some(node);
    }
    node.children().iter().find_map(|c| find_in(c.as_ref(), id))
}

/// 节点自身是否是接受该载荷的拖放目标。
fn drop_target_in(node: &dyn Widget, payload: &crate::event::DragPayload) -> Option<String> {
    if node.is_disabled() || !node_is_visible(node) {
        return None;
    }
    node.drop_target()
        .filter(|target| target.accepts(payload))
        .map(|_| node.id().to_string())
}

/// 浮层内同样从命中节点向浮层根冒泡，否则包在容器里的目标永远收不到拖放。
fn drop_target_in_popup(
    popup: &Popup,
    pos: Pos,
    payload: &crate::event::DragPayload,
) -> Option<String> {
    let hit = deepest_at(popup.widget.as_ref(), pos)?;
    let path = find_path_in(popup.widget.as_ref(), hit.id())?;
    drop_target_along_path(popup.widget.as_ref(), &path, payload)
}

/// 沿根到命中节点的路径从深到浅找第一个接受者。
///
/// `path` 是相对 `root` 的子槽位序列（与 `UiTree::find_path` 一致）。
fn drop_target_along_path(
    root: &dyn Widget,
    path: &[usize],
    payload: &crate::event::DragPayload,
) -> Option<String> {
    // 先按路径下到命中节点，再从命中节点向上回溯。
    let mut chain: Vec<&dyn Widget> = vec![root];
    let mut current = root;
    for &slot in path {
        let child = current.children().get(slot)?;
        current = child.as_ref();
        chain.push(current);
    }
    chain
        .iter()
        .rev()
        .find_map(|node| drop_target_in(*node, payload))
}

fn find_path_in(node: &dyn Widget, id: &str) -> Option<Vec<usize>> {
    fn walk(node: &dyn Widget, id: &str, path: &mut Vec<usize>) -> bool {
        if node.id() == id {
            return true;
        }
        for (index, child) in node.children().iter().enumerate() {
            path.push(index);
            if walk(child.as_ref(), id, path) {
                return true;
            }
            path.pop();
        }
        false
    }

    let mut path = Vec::new();
    walk(node, id, &mut path).then_some(path)
}

fn find_in_mut<'a>(node: &'a mut dyn Widget, id: &str) -> Option<&'a mut dyn Widget> {
    if node.id() == id {
        return Some(node);
    }
    match node.children_mut_for_traversal() {
        Some(children) => children
            .iter_mut()
            .find_map(|c| find_in_mut(c.as_mut(), id)),
        None => None,
    }
}

fn broadcast(
    node: &mut dyn Widget,
    ctx: &mut EventCtx,
    event: &UiEvent,
    acc: &mut EventResult,
    redraw_rects: &mut Vec<Rect>,
    tick_subscribers: &mut usize,
    relayout_nodes: &mut Vec<String>,
) {
    // 关闭或隐藏的节点及其整棵子树不参与树级广播。隐藏 Spinner/Skeleton
    // 不应继续制造 Tick 订阅或把隐藏矩形推进脏区列表。
    if !node_is_visible(node) {
        return;
    }
    // `Tick` 是每帧心跳：只发给显式订阅的节点（`wants_tick`），
    // 否则每帧 8 轮 × 全树虚调用。其他广播事件（Focus/Resize）照常全员送达。
    let is_tick = matches!(event, UiEvent::Tick);
    let wants = !is_tick || node.wants_tick();
    let redraw_before = ctx.redraw;
    let relayout_before = ctx.relayout;
    let r = if wants {
        deliver_event(node, ctx, event)
    } else {
        EventResult::Ignored
    };
    let requested_redraw = r.needs_redraw() || (!redraw_before && ctx.redraw);
    let requested_relayout = r.needs_relayout() || (!relayout_before && ctx.relayout);
    ctx.redraw = false;
    ctx.relayout = false;
    if requested_redraw || requested_relayout {
        // 广播事件（Tick 等）没有单一 target：记录每个**真的要求重绘/重排**的节点矩形，
        // 稍后逐块标脏，而不是整窗重绘（见 §35）。
        redraw_rects.push(node.rect());
    }
    *acc = acc.merge(r);
    if requested_redraw {
        *acc = acc.merge(EventResult::Redraw);
    }
    if requested_relayout {
        if ctx.relayout_from.is_none() {
            ctx.relayout_from = Some(node.id().to_string());
        }
        relayout_nodes.push(node.id().to_string());
        *acc = acc.merge(EventResult::Relayout);
    }
    if is_tick && node.wants_tick() {
        // 统计本次 Tick 分发后的最新意愿：组件在处理 Tick 时取消订阅，
        // 下一帧等待就不应再为它维持忙档。
        *tick_subscribers += 1;
    }
    if let Some(children) = node.children_mut_for_traversal() {
        for child in children.iter_mut() {
            broadcast(
                child.as_mut(),
                ctx,
                event,
                acc,
                redraw_rects,
                tick_subscribers,
                relayout_nodes,
            );
        }
    }
}

/// 绘制轨迹诊断开关（`Y901_PAINT_TRACE=1`）。
///
/// **必须缓存**：这行判断曾经直接写在 `render_pass` 的"要不要画这个节点"分支里，
/// 于是**每个节点每帧**都做一次 `env::var_os`（一次环境变量查找，几十到两百纳秒）。
/// 11k 节点的整帧重绘因此多花约 1ms —— 比整个布局还贵，而且完全不可见
/// （它看起来只是"渲染慢"）。**任何 per-node / per-frame 路径都不许调 `env::var*`。**
fn paint_trace_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("Y901_PAINT_TRACE").is_some())
}
/// 一个绘制/命中条目：路径 + 包围盒 + 生效层级。
#[derive(Clone, Copy, Debug)]
struct PaintEntry {
    /// 父节点在 `paint_order` 里的下标（根 = `None`）。
    ///
    /// 为什么不存 `Vec<usize>` 路径：DFS 下父节点一定先于子节点入表，
    /// 所以只用 `(父下标, 在父中的 slot)` 就能重建路径。
    /// 每节点一次 `path.clone()` 就是一次堆分配（实测：10k 节点 1.9次分配/节点）。
    parent: Option<usize>,
    /// 在父节点 `children` 中的下标。
    slot: usize,
    rect: Rect,
    /// 屏幕可见区 = rect ∩ 祖先 clip；命中与裁剪共用。
    clip: Option<Rect>,
    /// **祖先**累积的裁切（不含自己的 `clip()`）。
    ///
    /// 绘制该节点时用的一半裁切：完整遍历里祖先逐个 push 自己的 `clip()`，
    /// 累积结果就是这个值；按 `paint_order` 单独重绘某节点时必须用同一份。
    render_clip: Option<Rect>,
    /// 该节点的墨迹边距（局部重绘的候选筛选要用，免得再查一次哈希表）。
    ink: f32,
}

/// 沿路径递归派发：进入时 Capture、末端 Target、返回时 Bubble。
///
/// 访问的节点数恰好等于路径长度，与树的规模无关。
fn dispatch_rec(
    node: &mut dyn Widget,
    rest: &[usize],
    ctx: &mut EventCtx,
    event: &UiEvent,
) -> (EventResult, bool) {
    // 末端：Target
    if rest.is_empty() {
        ctx.phase = EventPhase::Target;
        let r = deliver_event(node, ctx, event);
        let stop = ctx.stop_propagation || (r.is_handled() && !ctx.propagate);
        if r.needs_relayout() {
            ctx.relayout_from = Some(node.id().to_string());
        }
        return (r, stop);
    }

    // 进入：Capture
    ctx.phase = EventPhase::Capture;
    let mut result = deliver_event(node, ctx, event);
    if ctx.stop_propagation {
        return (result, true);
    }

    // 下潜
    let mut child_result = EventResult::Ignored;
    let mut child_stopped = false;
    if let Some(children) = node.children_mut_for_traversal() {
        if let Some(child) = children.get_mut(rest[0]) {
            let (r, s) = dispatch_rec(child.as_mut(), &rest[1..], ctx, event);
            child_result = r;
            child_stopped = s;
        }
    }
    result = result.merge(child_result);
    if result.needs_relayout() && ctx.relayout_from.is_none() {
        // 子节点没记到（例如它只返回 Redraw，是当前节点自己要求重排）
        ctx.relayout_from = Some(node.id().to_string());
    }
    if child_stopped {
        return (result, true);
    }

    // 返回：Bubble
    ctx.phase = EventPhase::Bubble;
    let r = deliver_event(node, ctx, event);
    result = result.merge(r);
    // 冒泡阶段的返回也可能要求重排（滚动容器就是在冒泡里处理滚轮的），
    // 这里再记一次"请求者"，否则脏区会标到命中目标（某一行）身上。
    if r.needs_relayout() && ctx.relayout_from.is_none() {
        ctx.relayout_from = Some(node.id().to_string());
    }
    let stop = ctx.stop_propagation || (r.is_handled() && !ctx.propagate);
    (result, stop)
}

/// 单遍渲染：Base 就地画，Overlay/Modal 记路径延后画。
#[allow(clippy::too_many_arguments)] // 内部递归函数：参数就是绘制所需的最小集合（与 draw_scene 同风格）
fn render_pass(
    node: &mut dyn Widget,
    ctx: &mut dyn RenderCtx,
    dirty: &DirtyRegion,
    // 节点索引表（矩形 + 墨迹边距）：判断"要不要重绘"时必须用 **rect ∪ 墨迹**。
    // 只看 rect 会让"墨迹压到脏区里的邻居"被漏画：脏区清屏把它的笔画擦掉，
    // 而它自己又没被重绘 → 局部刷新后笔画消失（StyledText 放宽裁剪后才暴露）。
    nodes: &FastMap<u64, NodeData>,
    // `paint_all`：**强制整树绘制**。局部重绘时画面被剪到脏区，脏区内必须按
    // **完整绘制顺序**重画（父背景 → 子 → 文字），否则会出现"父背景没画"的黑块。
    paint_all: bool,
    path: &mut Vec<usize>,
    // **复用缓存**（由 `UiTree::render` 持有）：避免每层每帧分配 `Vec`。
    rects: &mut Vec<Rect>,
    clips: &mut Vec<Option<Rect>>,
) {
    // 关闭的浮层：整棵子树都不绘制（与 rebuild_indices 共享同一不变量）。
    if !node_is_visible(node) {
        return;
    }
    // **零尺寸节点不画**：`paint_all`（全量帧）会无条件调用 `render`，而零矩形节点画不出任何
    // 有效像素——却可能触发除零或产生空裁剪下的异常绘制。组件侧只有一半实现了 `rect.w <= 0` 早退，
    // 在这里统一兜住，比逐个组件补防御更可靠（不改 Widget trait）。
    let node_rect = node.rect();
    // **整帧绘制时不需要查墨迹边距**：下面 `paint_all` 已经让条件恒真，
    // 而这次查表要 `id_key(node.id())`（字符串 FNV）+ 一次 map 查询 ——
    // 每帧每节点一次，11k 节点上实测就是白白多花一百多微秒。
    let ink_hits = !paint_all && !node_rect.is_empty() && {
        let margin = nodes
            .get(&crate::layout::key_of(node))
            .map(|d| d.ink)
            .unwrap_or(0.0);
        // `needs_paint` 只看 rect；这里补一条"墨迹与脏区相交"的判据。
        // 扩展量很小（通常 2~14px），不会明显增加绘制量，但能消除邻居擦除笔画的问题。
        margin > 0.0
            && dirty.intersects(Rect::new(
                node_rect.x - margin,
                node_rect.y - margin,
                node_rect.w + 2.0 * margin,
                node_rect.h + 2.0 * margin,
            ))
    };
    if (paint_all || node.needs_paint(dirty) || ink_hits) && !node_rect.is_empty() {
        // 诊断开关：按**真实绘制顺序**打印每个节点的 id/矩形/裁切，
        // 用于定位"文字被后画的背景盖掉"这类问题。
        if paint_trace_on() {
            let r = node.rect();
            eprintln!(
                "[paint] {:<24} rect=({:.0},{:.0} {:.0}x{:.0}) clip={:?}",
                node.id(),
                r.x,
                r.y,
                r.w,
                r.h,
                node.clip()
            );
        }
        node.render(ctx);
    }
    // 滚动容器：子节点只能画在视口内
    let clip = node.clip();
    if let Some(c) = clip {
        ctx.push_clip(c);
    }
    // 逐子控件剪裁（如 Grid 的每个格子）。
    //
    // 为什么要先算好：`children_mut()` 已经短临借了 `node`，
    // 循环里再调 `node.children_clip(..)` 会碰借用冲突。
    // **本节点的裁切写在 `clips` 尾部的一段里**，管理方式是"记下 base，用完 truncate"：
    // 递归每层都会往同一个 Vec 里 push，但**各自只读自己那一段**，所以互不覆盖。
    let base = clips.len();
    rects.clear();
    for c in node.children() {
        rects.push(c.rect());
    }
    let parent_rect = node.rect();
    for r in rects.iter() {
        clips.push(node.children_clip(*r).map(|c| c.intersect(parent_rect)));
    }
    let count = clips.len() - base;

    if let Some(children) = node.children_mut_for_traversal() {
        for (i, child) in children.iter_mut().enumerate().take(count) {
            // 先拷出值，避免递归期间持有 `clips` 的引用。
            let child_clip = clips[base + i];
            if let Some(c) = child_clip {
                ctx.push_clip(c);
            }
            path.push(i);
            render_pass(
                child.as_mut(),
                ctx,
                dirty,
                nodes,
                paint_all,
                path,
                rects,
                clips,
            );
            path.pop();
            if child_clip.is_some() {
                ctx.pop_clip();
            }
        }
    }
    // 收回本节点那一段（递归返回时它们已各自收回，这里保险地再收一次）。
    clips.truncate(base);
    if clip.is_some() {
        ctx.pop_clip();
    }
}

/// 弹层开启动画的缩放系数：保持既有 `0.8 → 1.0` 区间与安全下限。
#[inline]
fn popup_transition_scale(progress: f32) -> f32 {
    if !progress.is_finite() {
        return 1.0;
    }
    (0.8 + 0.2 * progress).clamp(0.6, 1.0)
}

/// 渲染处于开启动画中的弹层子树。
///
/// 支持完整 [`LayerSpec`] 的后端用隔离图层一次完成组透明度与仿射缩放，避免逐个
/// 图元分别透明造成重叠区颜色变深；旧后端在占位层配对后回退到
/// `push_transform` + 背景膜，保持原有兼容语义，不静默丢失动画。
#[allow(clippy::too_many_arguments)]
fn render_popup_animated(
    widget: &mut dyn Widget,
    ctx: &mut dyn RenderCtx,
    dirty: &DirtyRegion,
    nodes: &FastMap<u64, NodeData>,
    paint_all: bool,
    path: &mut Vec<usize>,
    rects: &mut Vec<Rect>,
    clips: &mut Vec<Option<Rect>>,
    layer_bounds: Rect,
    anchor: Pos,
    progress: f32,
    legacy_film: Rect,
) {
    let scale = popup_transition_scale(progress);
    let opacity = if progress.is_finite() {
        progress.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let spec = LayerSpec::new(layer_bounds, opacity)
        .with_transform(Affine2D::uniform_scale_about(anchor, scale));
    if ctx.push_layer_spec(spec) {
        path.clear();
        rects.clear();
        clips.clear();
        render_pass(widget, ctx, dirty, nodes, paint_all, path, rects, clips);
        ctx.pop_layer();
        return;
    }
    // RenderCtx 契约：失败的 push_layer_spec 已压入占位层，必须配对弹出。
    ctx.pop_layer();

    ctx.push_transform(anchor, scale);
    path.clear();
    rects.clear();
    clips.clear();
    render_pass(widget, ctx, dirty, nodes, paint_all, path, rects, clips);
    ctx.pop_transform();
    let bg = ctx.background_color();
    let alpha = if progress.is_finite() {
        (1.0 - progress).clamp(0.0, 1.0)
    } else {
        0.0
    };
    ctx.fill_rect(legacy_film, crate::Color::rgba(bg.r, bg.g, bg.b, alpha));
}

/// 一条语义订阅。
struct Subscription {
    id: String,
    /// 上次看到的节点角色；`Widget::role` 虽通常静态，但指纹包含它。
    role: Role,
    /// 上次看到的指纹（语义面哈希 + 组件 revision）。
    rev: u64,
    /// 上次推送时的完整语义快照：差分需要全部对外可见字段。
    last_sem: crate::widget::Semantics,
    /// 最小推送间隔。
    interval: std::time::Duration,
    /// 下次允许检查的时间点。
    next_due: Instant,
}

/// 节点状态指纹：语义面哈希 + 组件 revision。
///
/// 语义面已含平台出口可消费的全部字段（含 props/无障碍状态/文本选区），
/// 因此任何对外可见变化都会改变指纹 —— 这正是"要不要推送"的判据。
fn fingerprint(node: &dyn Widget, role: Role, sem: &crate::widget::Semantics) -> u64 {
    crate::tree::hash_semantics(role, sem) ^ node.revision().wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

/// 语义差分：只保留外部工具关心的、且真的变了的字段。
///
/// 覆盖与 [`hash_semantics`] 相同的全部语义面：role / label / value /
/// description / actions / props / state 以及全部无障碍状态与关系字段。
///
/// 拍平是为了让订阅者拿到的形状与 `get_tree` 的 state 一致（`patch.text` 而不是
/// `patch.state.text`），也保持既有消费者的兼容性。
///
/// 敏感节点沿用 `get_tree` 的脱敏形状：value / description 为 `<redacted>`，
/// state / props 为空对象，text_selection 为 null。敏感标志解除时重新下发
/// 被遮蔽字段，避免订阅者只看到 `sensitive: false` 却拿不到恢复后的载荷。
fn semantic_patch(
    old_role: Role,
    old: &crate::widget::Semantics,
    new_role: Role,
    new: &crate::widget::Semantics,
) -> crate::json::Json {
    use crate::json::Json;

    let sensitive = new.sensitive;
    let redaction_changed = old.sensitive != new.sensitive;
    let unredacted = old.sensitive && !new.sensitive;
    let mut out = if sensitive {
        Json::obj()
    } else if unredacted {
        diff_state(&Json::Null, &new.state)
    } else {
        diff_state(&old.state, &new.state)
    };
    if old_role != new_role {
        out = out.set("role", new_role.as_str());
    }
    if old.label != new.label {
        out = out.set("label", new.label.as_str());
    }
    if old.value != new.value || redaction_changed {
        out = out.set(
            "value",
            if sensitive {
                "<redacted>"
            } else {
                new.value.as_str()
            },
        );
    }
    if old.description != new.description || redaction_changed {
        out = out.set(
            "description",
            if sensitive {
                "<redacted>"
            } else {
                new.description.as_str()
            },
        );
    }
    if sensitive && (old.state != new.state || redaction_changed) {
        out = out.set("state", Json::obj());
    }
    if old.disabled != new.disabled {
        out = out.set("disabled", new.disabled);
    }
    if old.focused != new.focused {
        out = out.set("focused", new.focused);
    }
    let optional_bool = |value: Option<bool>| match value {
        Some(value) => Json::Bool(value),
        None => Json::Null,
    };
    if old.required != new.required {
        out = out.set("required", optional_bool(new.required));
    }
    if old.invalid != new.invalid {
        out = out.set("invalid", optional_bool(new.invalid));
    }
    if old.orientation != new.orientation {
        out = out.set(
            "orientation",
            match new.orientation {
                Some(Axis::Horizontal) => Json::Str("horizontal".into()),
                Some(Axis::Vertical) => Json::Str("vertical".into()),
                None => Json::Null,
            },
        );
    }
    if old.props != new.props || redaction_changed {
        let mut props = Json::obj();
        if !sensitive {
            for (key, value) in &new.props {
                props = props.set(key, value.as_str());
            }
        }
        out = out.set("props", props);
    }
    if old.exposed_to_ai != new.exposed_to_ai {
        out = out.set("exposed_to_ai", new.exposed_to_ai);
    }
    if old.sensitive != new.sensitive {
        out = out.set("sensitive", sensitive);
    }
    if old.actions != new.actions {
        out = out.set(
            "actions",
            Json::Arr(new.actions.iter().map(ActionSpec::to_json).collect()),
        );
    }
    if old.expanded != new.expanded {
        out = out.set("expanded", optional_bool(new.expanded));
    }
    if old.has_popup != new.has_popup {
        out = out.set(
            "has_popup",
            match new.has_popup {
                Some(kind) => Json::Str(kind.as_str().into()),
                None => Json::Null,
            },
        );
    }
    if old.controls != new.controls {
        out = out.set(
            "controls",
            Json::Arr(new.controls.iter().cloned().map(Json::Str).collect()),
        );
    }
    if old.active_descendant != new.active_descendant {
        out = out.set(
            "active_descendant",
            match new.active_descendant.as_deref() {
                Some(id) => Json::Str(id.into()),
                None => Json::Null,
            },
        );
    }
    if old.checked != new.checked {
        out = out.set("checked", optional_bool(new.checked));
    }
    if old.selected != new.selected {
        out = out.set("selected", optional_bool(new.selected));
    }
    if old.level != new.level {
        out = out.set(
            "level",
            match new.level {
                Some(level) => Json::Num(f64::from(level)),
                None => Json::Null,
            },
        );
    }
    if old.value_range != new.value_range {
        out = out.set(
            "value_range",
            match new.value_range {
                Some((min, max)) => Json::Arr(vec![Json::Num(min), Json::Num(max)]),
                None => Json::Null,
            },
        );
    }
    if old.value_step != new.value_step {
        out = out.set(
            "value_step",
            match new.value_step {
                Some(step) => Json::Num(step),
                None => Json::Null,
            },
        );
    }
    if old.labelled_by != new.labelled_by {
        out = out.set(
            "labelled_by",
            Json::Arr(new.labelled_by.iter().cloned().map(Json::Str).collect()),
        );
    }
    if old.described_by != new.described_by {
        out = out.set(
            "described_by",
            Json::Arr(new.described_by.iter().cloned().map(Json::Str).collect()),
        );
    }
    if old.live != new.live {
        out = out.set("live", new.live.as_str());
    }
    if old.modal != new.modal {
        out = out.set("modal", optional_bool(new.modal));
    }
    if old.text_selection != new.text_selection || redaction_changed {
        out = out.set(
            "text_selection",
            if sensitive {
                Json::Null
            } else {
                match new.text_selection {
                    Some(selection) => Json::obj()
                        .set("anchor", selection.anchor)
                        .set("focus", selection.focus),
                    None => Json::Null,
                }
            },
        );
    }
    out
}

/// 计算两个扁平状态对象的差分（变化的新值 + 被删除键的 `null`）。
fn diff_state(old: &crate::json::Json, new: &crate::json::Json) -> crate::json::Json {
    use crate::json::Json;

    let mut out: Vec<(String, Json)> = Vec::new();
    if let Json::Obj(map) = new {
        for (key, value) in map {
            let changed = match old {
                Json::Obj(old_map) => old_map
                    .iter()
                    .find(|(k, _)| k == key)
                    .map(|(_, v)| v != value)
                    .unwrap_or(true),
                _ => true,
            };
            if changed {
                out.push((key.clone(), value.clone()));
            }
        }
        if let Json::Obj(old_map) = old {
            for (key, _) in old_map {
                if !map.iter().any(|(new_key, _)| new_key == key) {
                    out.push((key.clone(), Json::Null));
                }
            }
        }
    } else if let Json::Obj(old_map) = old {
        for (key, _) in old_map {
            out.push((key.clone(), Json::Null));
        }
    }
    Json::Obj(out)
}

fn patch_is_empty(patch: &crate::json::Json) -> bool {
    matches!(patch, crate::json::Json::Obj(map) if map.is_empty())
}

/// 树销毁时同样完成控件生命周期收尾（根树 + 浮层）。
///
/// 移除/替换路径会显式调用 `unmount_recursive`；直接丢弃整棵树时也必须让
/// 控件看到 `release_textures` / `on_unmount`，否则依赖卸载钩子注销订阅或释放
/// 外部资源的控件会泄漏。若当前已处于 panic 展开中，则跳过钩子避免二次展开。
impl Drop for UiTree {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        let mut releases = Vec::new();
        unmount_recursive_ref(self.root.as_mut(), &mut releases);
        for popup in std::mem::take(&mut self.popups) {
            unmount_recursive(popup.widget, &mut releases);
        }
    }
}

/// 递归调用卸载钩子：先释放子树资源，再释放自己。
fn unmount_recursive(mut node: Box<dyn Widget>, releases: &mut Vec<crate::image::TextureId>) {
    if let Some(children) = node.children_mut_for_traversal() {
        let taken: Vec<Box<dyn Widget>> = std::mem::take(children);
        for child in taken {
            unmount_recursive(child, releases);
        }
    }
    // 先收集纹理所有权，再走卸载钩子（资源回收要在对象消失前记下）
    node.release_textures(releases);
    node.on_unmount();
}

/// `Drop` 路径无法移动 `Box<dyn Widget>`，但仍按同一后序规则遍历并调用钩子。
fn unmount_recursive_ref(node: &mut dyn Widget, releases: &mut Vec<crate::image::TextureId>) {
    if let Some(children) = node.children_mut_for_traversal() {
        let taken: Vec<Box<dyn Widget>> = std::mem::take(children);
        for child in taken {
            unmount_recursive(child, releases);
        }
    }
    node.release_textures(releases);
    node.on_unmount();
}

/// 递归触发挂载钩子（初始树用）。
fn mount_recursive(node: &mut dyn Widget, invalidation: &crate::signal::Invalidation) {
    let mut ctx = crate::widget::MountCtx::new(node.id().to_string(), invalidation.clone());
    node.on_mount(&mut ctx);
    node.for_each_state_child_mut(&mut |child| {
        mount_recursive(child, invalidation);
    });
}

// ---------------------------------------------------------------------------
// revision 辅助：语义面哈希 / generation 登记
// ---------------------------------------------------------------------------

/// 语义面哈希：**平台出口或工具可消费的字段**都参与。
///
/// 进：role / label / value / description / actions / props / 所有状态与无障碍字段
/// （含 modal、active_descendant、text_selection）
/// 不进：id（身份）、rect（几何）
///
/// `focused` 由调用方传入（框架拥有），组件自报的 `semantics().focused` 会被覆盖。
/// 用 FNV-1a 增量写入，不构造中间 String（比 to_string 快数倍）。
fn semantic_hash(node: &dyn Widget, ancestors: &[&dyn Widget], focused: bool) -> u64 {
    let mut sem = decorate_semantics(node.id(), node.semantics(), ancestors);
    sem.focused = focused;
    crate::tree::hash_semantics(node.role(), &sem)
}

/// 纯函数版本：给定 `(role, Semantics)` 计算语义面哈希。
///
/// 公开只是工程妥协：`tests/` 是独立 crate，需要和实现共用同一份哈希，
/// 否则碰撞统计测的就不是产品代码。**不属于稳定 API，不要依赖。**
///
/// 分隔符说明：每个字段结尾都会喂一次 `0xff`，避免 `"ab"+"c"` 与 `"a"+"bc"`
/// 落在同一状态机上。
#[doc(hidden)]
pub fn hash_semantics(role: Role, sem: &crate::widget::Semantics) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for b in bytes {
            h ^= *b as u64;
            h = h.wrapping_mul(0x1000_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x1000_0000_01b3);
    };

    feed(role.as_str().as_bytes());
    feed(sem.label.as_bytes());
    feed(sem.value.as_bytes());
    feed(sem.description.as_bytes());
    // props 会进入 ARIA/AccessKit 属性，也用于公告节点与多行判定；漏掉它会让
    // 属性变化在动态刷新时静默丢失。
    for (key, value) in &sem.props {
        feed(key.as_bytes());
        feed(value.as_bytes());
    }
    feed(&u64::from(sem.disabled).to_le_bytes());
    feed(&u64::from(sem.sensitive).to_le_bytes());
    feed(&u64::from(sem.focused).to_le_bytes());
    feed(&u64::from(sem.exposed_to_ai).to_le_bytes());
    feed(sem.state.to_string().as_bytes());
    // **无障碍状态必须进哈希**：否则"复选框从未勾选变成勾选"不会触发语义失效，
    // 屏幕阅读器就读不到状态变化（这是 a11y 桥最典型的静默 bug）。
    for flag in [
        sem.expanded,
        sem.checked,
        sem.selected,
        sem.required,
        sem.invalid,
    ] {
        feed(&[match flag {
            None => 0u8,
            Some(false) => 1,
            Some(true) => 2,
        }]);
    }
    feed(
        sem.has_popup
            .map(PopupKind::as_str)
            .unwrap_or("")
            .as_bytes(),
    );
    for id in &sem.controls {
        feed(id.as_bytes());
    }
    // active_descendant 会被 UIA/AT-SPI/ARIA 映射为当前活动项；切换活动项
    // 必须推进 revision，否则平台树会继续指向旧节点。
    match sem.active_descendant.as_deref() {
        Some(id) => {
            feed(&[1]);
            feed(id.as_bytes());
        }
        None => feed(&[0]),
    }
    feed(&sem.level.unwrap_or(u32::MAX).to_le_bytes());
    match sem.value_range {
        Some((min, max)) => {
            feed(&min.to_le_bytes());
            feed(&max.to_le_bytes());
        }
        None => feed(&0u64.to_le_bytes()),
    }
    feed(&sem.value_step.unwrap_or(f64::NAN).to_le_bytes());
    feed(&[match sem.orientation {
        None => 0u8,
        Some(Axis::Horizontal) => 1,
        Some(Axis::Vertical) => 2,
    }]);
    for id in &sem.labelled_by {
        feed(id.as_bytes());
    }
    for id in &sem.described_by {
        feed(id.as_bytes());
    }
    feed(sem.live.as_str().as_bytes());
    // modal 只对 dialog/alertdialog 角色生效，但仍是独立无障碍语义。
    feed(&[match sem.modal {
        None => 0u8,
        Some(false) => 1u8,
        Some(true) => 2u8,
    }]);
    for action in &sem.actions {
        feed(action.name.as_bytes());
        // InputKind 是 4 值枚举，u8 足够；不是截断
        feed(&[action.input as u8]);
    }
    // 文本选区会被映射成平台 TextRun；锚点/焦点变化也必须触发语义刷新。
    match sem.text_selection {
        Some(selection) => {
            feed(&[1]);
            feed(&(selection.anchor as u64).to_le_bytes());
            feed(&(selection.focus as u64).to_le_bytes());
        }
        None => feed(&[0]),
    }
    h
}

/// 收集子树里所有 id（前序）。
fn collect_ids(node: &dyn Widget) -> Vec<String> {
    let mut out = vec![node.id().to_string()];
    node.for_each_state_child(&mut |child| {
        out.extend(collect_ids(child));
    });
    out
}

#[cfg(debug_assertions)]
fn debug_widget_structure_snapshot(node: &dyn Widget) -> Vec<(Vec<usize>, String)> {
    fn walk(node: &dyn Widget, path: &mut Vec<usize>, out: &mut Vec<(Vec<usize>, String)>) {
        out.push((path.clone(), node.id().to_string()));
        let mut index = 0usize;
        node.for_each_state_child(&mut |child| {
            path.push(index);
            index += 1;
            walk(child, path, out);
            path.pop();
        });
    }

    let mut out = Vec::new();
    let mut path = Vec::new();
    walk(node, &mut path, &mut out);
    out
}

#[cfg(debug_assertions)]
#[derive(PartialEq)]
struct DebugWidgetTransactionNode {
    path: Vec<usize>,
    id: String,
    layout_version: u64,
    open: bool,
    disabled: bool,
    visibility: Visibility,
    focusable: bool,
    modal: bool,
    clip: Option<Rect>,
}

#[cfg(debug_assertions)]
fn debug_widget_transaction_snapshot(node: &dyn Widget) -> Vec<DebugWidgetTransactionNode> {
    fn walk(node: &dyn Widget, path: &mut Vec<usize>, out: &mut Vec<DebugWidgetTransactionNode>) {
        out.push(DebugWidgetTransactionNode {
            path: path.clone(),
            id: node.id().to_string(),
            layout_version: node.layout_version(),
            open: node.is_open(),
            disabled: node.is_disabled(),
            visibility: node.visibility(),
            focusable: node.focusable(),
            modal: node.is_modal(),
            clip: node.clip(),
        });
        let mut index = 0usize;
        node.for_each_state_child(&mut |child| {
            path.push(index);
            index += 1;
            walk(child, path, out);
            path.pop();
        });
    }

    let mut out = Vec::new();
    let mut path = Vec::new();
    walk(node, &mut path, &mut out);
    out
}

fn collect_duplicate_ids(
    node: &dyn Widget,
    seen: &mut std::collections::HashSet<String>,
    out: &mut Vec<String>,
) {
    let id = node.id();
    if !seen.insert(id.to_string()) && !out.iter().any(|known| known == id) {
        out.push(id.to_string());
    }
    // 逻辑子控件也必须参与重复 id 校验：DockLayout 的隐藏面板虽不在
    // `children()` 中，但重新显示后会进入活动树；若在此漏检，索引会被破坏。
    node.for_each_state_child(&mut |child| {
        collect_duplicate_ids(child, &mut *seen, &mut *out);
    });
}

/// 把子树里每个 id 从所有 revision 相关 map 里清掉，并吊销布局缓存条目。
fn forget_recursive(node: &dyn Widget, tree: &mut UiTree) {
    let id = node.id().to_string();
    tree.generations.remove(&id);
    tree.last_semantic.remove(&id);
    tree.rev.remove(&id);
    tree.pending_semantic.remove(&id);
    // **布局缓存也要吊销**：新实例的 `layout_version()` 从 0 开始，与旧实例相同；
    // 视口/约束没变时 `is_fresh_by_key` 会命中旧条目、直接返回旧尺寸而**不调 `measure`**。
    // 见 `LayoutCache::forget` 的说明与 `tests/layout_cache_identity.rs`。
    tree.cache.forget(crate::layout::key_of(node));
    node.for_each_state_child(&mut |child| {
        forget_recursive(child, tree);
    });
}

fn notify_popup_closed_recursive(node: &mut dyn Widget, popup_id: &str) {
    node.on_popup_closed(popup_id);
    node.for_each_state_child_mut(&mut |child| {
        notify_popup_closed_recursive(child, popup_id);
    });
}

#[cfg(test)]
mod dirty_clip_tests {
    //! **脏区剪裁重绘（方案 D）的安全网。**
    //!
    //! 用一个记录型 `RenderCtx` 记下每次绘制及其当时的剪裁区，
    //! 从而在**没有 GPU / 没有屏幕** 的情况下验证：父背景是否在脏区内被重画、
    //! 画面是否被限制在脏区内、以及 full 路径是否仍为不加剪裁的全量。
    use super::*;
    use crate::event::{EventResult, UiEvent};
    use crate::layout::LayoutCache;
    use crate::widget::{EventCtx, RenderCtx, Semantics, Widget};
    use crate::{BlendMode, Color, Constraints, Pos, Rect, Size};
    use std::rc::Rc;

    /// 记录一次绘制：`(类型, 矩形, 当时的剪裁区)`。
    #[derive(Debug, Clone)]
    struct Op {
        kind: &'static str,
        rect: Rect,
        clip: Option<Rect>,
        layer_depth: usize,
    }

    struct RecordingCtx {
        size: Size,
        ops: Vec<Op>,
        clips: Vec<Rect>,
        anim: crate::animation::AnimSnapshot,
        accept_layers: bool,
        layers: Vec<LayerSpec>,
        layer_depth: usize,
        layer_pops: usize,
        transforms: Vec<(Pos, f32)>,
        transform_pushes: usize,
    }

    impl RecordingCtx {
        fn new(w: f32, h: f32) -> Self {
            Self {
                size: Size::new(w, h),
                ops: Vec::new(),
                clips: Vec::new(),
                anim: crate::animation::AnimSnapshot::default(),
                accept_layers: false,
                layers: Vec::new(),
                layer_depth: 0,
                layer_pops: 0,
                transforms: Vec::new(),
                transform_pushes: 0,
            }
        }

        /// 当前剪裁 = 栈顶与下层逐级求交（与真实后端一致）。
        fn clip_now(&self) -> Option<Rect> {
            let mut it = self.clips.iter();
            let mut acc = *it.next()?;
            for c in it {
                acc = acc.intersect(*c);
            }
            Some(acc)
        }

        fn fills(&self) -> Vec<&Op> {
            self.ops.iter().filter(|o| o.kind == "fill").collect()
        }
    }

    // `RenderCtx: TextMetrics`（超级 trait），因此测试上下文也要实现度量。
    //
    // 用等宽假字体（0.5 × 字号 × 字符数），目的是让测试与实际字体无关。
    impl crate::widget::TextMetrics for RecordingCtx {
        fn measure_text(&self, text: &str, style: &crate::TextStyle) -> Size {
            let px = style.size.unwrap_or(16.0);
            Size::new(text.chars().count() as f32 * px * 0.5, px)
        }
        fn line_height(&self, style: &crate::TextStyle) -> f32 {
            style.size.unwrap_or(16.0)
        }
        fn scale(&self) -> f32 {
            1.0
        }
    }

    impl RenderCtx for RecordingCtx {
        fn size(&self) -> Size {
            self.size
        }
        fn fill_rect(&mut self, rect: Rect, _color: Color) {
            self.ops.push(Op {
                kind: "fill",
                rect,
                clip: self.clip_now(),
                layer_depth: self.layer_depth,
            });
        }
        fn stroke_rect(&mut self, rect: Rect, _color: Color, _width: f32) {
            self.ops.push(Op {
                kind: "stroke",
                rect,
                clip: self.clip_now(),
                layer_depth: self.layer_depth,
            });
        }
        fn draw_text(&mut self, origin: Pos, _text: &str, _style: &crate::TextStyle) -> f32 {
            self.ops.push(Op {
                kind: "text",
                rect: Rect::new(origin.x, origin.y, 1.0, 1.0),
                clip: self.clip_now(),
                layer_depth: self.layer_depth,
            });
            origin.x
        }
        fn push_clip(&mut self, rect: Rect) {
            self.clips.push(rect);
        }
        fn pop_clip(&mut self) {
            self.clips.pop();
        }
        fn set_animations(&mut self, snapshot: &crate::animation::AnimSnapshot) {
            self.anim = snapshot.clone();
        }
        fn animation(&self, key: u64) -> f32 {
            self.anim.get(key).unwrap_or(1.0)
        }
        fn push_transform(&mut self, origin: Pos, scale: f32) {
            self.transforms.push((origin, scale));
            self.transform_pushes += 1;
        }
        fn pop_transform(&mut self) {
            self.transforms.pop();
        }
        fn push_layer_spec(&mut self, spec: LayerSpec) -> bool {
            self.layers.push(spec);
            if self.accept_layers {
                self.layer_depth += 1;
                true
            } else {
                false
            }
        }
        fn pop_layer(&mut self) {
            self.layer_pops += 1;
            self.layer_depth = self.layer_depth.saturating_sub(1);
        }
    }

    /// 一个"有背景的容器"：自己填一块背景，并持有子节点。
    struct PaintBox {
        id: String,
        rect: Rect,
        bg: Color,
        kids: Vec<Box<dyn Widget>>,
    }

    impl PaintBox {
        fn new(id: &str, bg: Color, kids: Vec<Box<dyn Widget>>) -> Self {
            Self {
                id: id.to_string(),
                rect: Rect::ZERO,
                bg,
                kids,
            }
        }
    }

    impl Widget for PaintBox {
        fn id(&self) -> &str {
            &self.id
        }
        fn measure(
            &mut self,
            _m: &dyn crate::widget::TextMetrics,
            c: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            c.constrain(Size::new(200.0, 100.0))
        }
        fn arrange(
            &mut self,
            rect: Rect,
            _m: &dyn crate::widget::TextMetrics,
            _cache: &mut LayoutCache,
        ) {
            self.rect = rect;
            // 子节点占右下一块：方便测"子标脏→父背景也重画"
            let child = Rect::new(rect.x + 10.0, rect.y + 10.0, 40.0, 20.0);
            for k in self.kids.iter_mut() {
                k.arrange(child, _m, _cache);
            }
        }
        fn rect(&self) -> Rect {
            self.rect
        }
        fn event(&mut self, _c: &mut EventCtx, _e: &UiEvent) -> EventResult {
            EventResult::Ignored
        }
        fn render(&mut self, ctx: &mut dyn RenderCtx) {
            ctx.fill_rect(self.rect, self.bg);
        }
        fn semantics(&self) -> Semantics {
            Semantics::default()
        }
        fn children(&self) -> &[Box<dyn Widget>] {
            &self.kids
        }
        fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
            Some(&mut self.kids)
        }
    }

    /// 一个**永远得到零矩形**的节点：用来验证 render_pass 的零尺寸早退。
    struct ZeroBox {
        id: String,
        rendered: Rc<std::cell::Cell<usize>>,
    }

    impl Widget for ZeroBox {
        fn id(&self) -> &str {
            &self.id
        }
        fn measure(
            &mut self,
            _m: &dyn crate::widget::TextMetrics,
            c: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            c.constrain(Size::ZERO)
        }
        fn arrange(
            &mut self,
            _rect: Rect,
            _m: &dyn crate::widget::TextMetrics,
            _c: &mut LayoutCache,
        ) {
            // 强制零矩形，不管布局给什么
        }
        fn rect(&self) -> Rect {
            Rect::ZERO
        }
        fn event(&mut self, _c: &mut EventCtx, _e: &UiEvent) -> EventResult {
            EventResult::Ignored
        }
        fn render(&mut self, _ctx: &mut dyn RenderCtx) {
            self.rendered.set(self.rendered.get() + 1);
        }
        fn semantics(&self) -> Semantics {
            Semantics::default()
        }
    }

    struct SizedBox {
        id: &'static str,
        size: Size,
        rect: Rect,
        color: Color,
    }

    impl SizedBox {
        fn new(id: &'static str, size: Size, color: Color) -> Self {
            Self {
                id,
                size,
                rect: Rect::ZERO,
                color,
            }
        }
    }

    impl Widget for SizedBox {
        fn id(&self) -> &str {
            self.id
        }

        fn measure(
            &mut self,
            _m: &dyn crate::widget::TextMetrics,
            c: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            c.constrain(self.size)
        }

        fn arrange(
            &mut self,
            rect: Rect,
            _m: &dyn crate::widget::TextMetrics,
            _cache: &mut LayoutCache,
        ) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn event(&mut self, _c: &mut EventCtx, _e: &UiEvent) -> EventResult {
            EventResult::Ignored
        }

        fn render(&mut self, ctx: &mut dyn RenderCtx) {
            ctx.fill_rect(self.rect, self.color);
        }

        fn semantics(&self) -> Semantics {
            Semantics::default()
        }
    }

    /// 一个会通过 `LayerSpec` 产生 blur halo 的探针控件。
    struct HaloChild {
        rect: Rect,
        renders: Rc<std::cell::Cell<usize>>,
        sigma: f32,
        halo: f32,
    }

    impl Widget for HaloChild {
        fn id(&self) -> &str {
            "halo"
        }

        fn measure(
            &mut self,
            _m: &dyn crate::widget::TextMetrics,
            c: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            c.constrain(Size::new(40.0, 40.0))
        }

        fn arrange(
            &mut self,
            rect: Rect,
            _m: &dyn crate::widget::TextMetrics,
            _cache: &mut LayoutCache,
        ) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn ink_overflow(&self, _metrics: &dyn crate::widget::TextMetrics) -> Option<f32> {
            Some(self.halo)
        }

        fn event(&mut self, _c: &mut EventCtx, _e: &UiEvent) -> EventResult {
            EventResult::Ignored
        }

        fn render(&mut self, ctx: &mut dyn RenderCtx) {
            self.renders.set(self.renders.get() + 1);
            let spec = LayerSpec::new(self.rect, 1.0).with_gaussian_blur(self.sigma);
            if ctx.push_layer_spec(spec) {
                ctx.fill_rect(self.rect, Color::rgba(0.8, 0.2, 0.2, 1.0));
                ctx.pop_layer();
            } else {
                ctx.pop_layer();
            }
        }

        fn semantics(&self) -> Semantics {
            Semantics::default()
        }
    }

    struct HaloRoot {
        rect: Rect,
        kids: Vec<Box<dyn Widget>>,
    }

    impl Widget for HaloRoot {
        fn id(&self) -> &str {
            "halo-root"
        }

        fn measure(
            &mut self,
            _m: &dyn crate::widget::TextMetrics,
            c: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            c.constrain(Size::new(200.0, 100.0))
        }

        fn arrange(
            &mut self,
            rect: Rect,
            m: &dyn crate::widget::TextMetrics,
            cache: &mut LayoutCache,
        ) {
            self.rect = rect;
            for child in &mut self.kids {
                child.arrange(Rect::new(20.0, 20.0, 40.0, 40.0), m, cache);
            }
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn event(&mut self, _c: &mut EventCtx, _e: &UiEvent) -> EventResult {
            EventResult::Ignored
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn semantics(&self) -> Semantics {
            Semantics::default()
        }

        fn children(&self) -> &[Box<dyn Widget>] {
            &self.kids
        }

        fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
            Some(&mut self.kids)
        }
    }

    /// 带动态尺寸与投影 halo 的浮层面板探针。
    struct ShadowPanel {
        id: &'static str,
        rect: Rect,
        halo: f32,
        size: Rc<std::cell::Cell<Size>>,
        kids: Vec<Box<dyn Widget>>,
    }

    impl ShadowPanel {
        fn new(id: &'static str, halo: f32, size: Size) -> Self {
            Self {
                id,
                rect: Rect::ZERO,
                halo,
                size: Rc::new(std::cell::Cell::new(size)),
                kids: Vec::new(),
            }
        }
    }

    impl Widget for ShadowPanel {
        fn id(&self) -> &str {
            self.id
        }

        fn measure(
            &mut self,
            _m: &dyn crate::widget::TextMetrics,
            c: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            c.constrain(self.size.get())
        }

        fn arrange(
            &mut self,
            rect: Rect,
            m: &dyn crate::widget::TextMetrics,
            cache: &mut LayoutCache,
        ) {
            self.rect = rect;
            for child in &mut self.kids {
                child.arrange(rect, m, cache);
            }
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn ink_overflow(&self, _metrics: &dyn crate::widget::TextMetrics) -> Option<f32> {
            Some(self.halo)
        }

        fn event(&mut self, _c: &mut EventCtx, _e: &UiEvent) -> EventResult {
            EventResult::Ignored
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn semantics(&self) -> Semantics {
            Semantics::default()
        }

        fn children(&self) -> &[Box<dyn Widget>] {
            &self.kids
        }

        fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
            Some(&mut self.kids)
        }
    }

    fn halo_tree() -> (UiTree, Rc<std::cell::Cell<usize>>) {
        let renders = Rc::new(std::cell::Cell::new(0usize));
        let root = HaloRoot {
            rect: Rect::ZERO,
            kids: vec![Box::new(HaloChild {
                rect: Rect::ZERO,
                renders: Rc::clone(&renders),
                sigma: 4.0,
                halo: 12.0,
            })],
        };
        let mut tree = UiTree::new(Box::new(root));
        let metrics = RecordingCtx::new(200.0, 100.0);
        tree.layout(Size::new(200.0, 100.0), &metrics);
        let mut ctx = RecordingCtx::new(200.0, 100.0);
        ctx.accept_layers = true;
        tree.render(&mut ctx);
        assert_eq!(renders.get(), 1, "首帧应绘制探针");
        (tree, renders)
    }

    fn tree_with_box() -> UiTree {
        let child = PaintBox::new("child", Color::rgba(0.2, 0.8, 0.2, 1.0), Vec::new());
        let root = PaintBox::new(
            "root",
            Color::rgba(0.1, 0.1, 0.1, 1.0),
            vec![Box::new(child)],
        );
        UiTree::new(Box::new(root))
    }

    /// 建树后**先做一次布局**：否则所有 `rect` 都是零矩形，`invalidate` 会并入空矩形、脏区为空，
    /// 后续断言全部无从谈起（这也是上一版 T1/T2 失败的原因）。
    fn laid_out_tree() -> UiTree {
        let mut tree = tree_with_box();
        let metrics = RecordingCtx::new(200.0, 100.0);
        tree.layout(Size::new(200.0, 100.0), &metrics);
        // **布局会把脏区置为 full**（视口变化），这里先渲染一次把它清掉，
        // 否则后续 `invalidate("child")` 落在 full 状态下不会产生局部脏区。
        let mut sink = RecordingCtx::new(200.0, 100.0);
        tree.render(&mut sink);
        tree
    }

    fn popup_animation_tree() -> UiTree {
        let mut tree = laid_out_tree();
        let popup = SizedBox::new(
            "popup",
            Size::new(80.0, 40.0),
            Color::rgba(0.9, 0.2, 0.2, 1.0),
        );
        assert!(tree.open_popup(Box::new(popup), Rect::new(10.0, 10.0, 20.0, 20.0)));
        tree.layout(Size::new(200.0, 100.0), &RecordingCtx::new(200.0, 100.0));
        assert!(
            tree.tick_animations(std::time::Duration::from_millis(40)),
            "弹层开启动画应在中段继续运行"
        );
        tree
    }

    #[test]
    fn popup_transition_uses_isolated_group_layer_when_supported() {
        let mut tree = popup_animation_tree();
        let popup_rect = tree.popup_rect("popup").expect("弹层矩形");
        let anchor = Pos::new(
            popup_rect.x + popup_rect.w * 0.5,
            popup_rect.y + popup_rect.h * 0.5,
        );

        let mut ctx = RecordingCtx::new(200.0, 100.0);
        ctx.accept_layers = true;
        tree.render(&mut ctx);

        assert_eq!(
            ctx.layers.len(),
            1,
            "支持 LayerSpec 的后端应只压入一个过渡层"
        );
        let progress = ctx
            .anim
            .get(crate::animation::key_of("popup"))
            .expect("本帧应注入弹层动画进度");
        assert!(
            progress > 0.0 && progress < 1.0,
            "中段动画进度应在 (0,1)，实际 {progress}"
        );
        let spec = ctx.layers[0];
        assert_eq!(spec.bounds, Rect::new(0.0, 0.0, 200.0, 100.0));
        assert!(
            (spec.opacity - progress).abs() < 1e-6,
            "组透明度必须直接取动画进度，不能退化为逐图元透明度"
        );
        let expected_scale = (0.8 + 0.2 * progress).clamp(0.6, 1.0);
        assert_eq!(
            spec.transform,
            Some(Affine2D::uniform_scale_about(anchor, expected_scale))
        );
        assert_eq!(spec.blend, BlendMode::Normal);
        assert!(spec.mask.is_none());
        assert_eq!(spec.gaussian_blur, 0.0);

        assert_eq!(ctx.layer_pops, 1, "成功图层必须配对弹出");
        assert_eq!(ctx.layer_depth, 0);
        assert_eq!(ctx.transform_pushes, 0, "新路径不得叠加旧 push_transform");
        assert!(ctx.transforms.is_empty());
        assert!(
            ctx.ops
                .iter()
                .any(|op| op.kind == "fill" && op.rect == popup_rect && op.layer_depth == 1),
            "弹层内容必须绘制在隔离层内部"
        );
        assert!(
            !ctx.ops
                .iter()
                .any(|op| op.kind == "fill" && op.rect == popup_rect && op.layer_depth == 0),
            "新路径不得再叠加旧背景膜"
        );
    }

    #[test]
    fn popup_transition_falls_back_when_layer_spec_is_unsupported() {
        let mut tree = popup_animation_tree();
        let popup_rect = tree.popup_rect("popup").expect("弹层矩形");

        let mut ctx = RecordingCtx::new(200.0, 100.0);
        ctx.accept_layers = false;
        tree.render(&mut ctx);

        assert_eq!(ctx.layers.len(), 1, "旧后端也应收到统一 LayerSpec 请求");
        assert_eq!(ctx.layer_pops, 1, "失败占位层必须配对弹出");
        assert_eq!(ctx.layer_depth, 0);
        assert_eq!(ctx.transform_pushes, 1, "回退路径必须保留既有缩放变换");
        assert!(ctx.transforms.is_empty(), "pop_transform 必须配对");
        let popup_fills: Vec<_> = ctx
            .ops
            .iter()
            .filter(|op| op.kind == "fill" && op.rect == popup_rect)
            .collect();
        assert_eq!(popup_fills.len(), 2, "回退路径应包含弹层内容 + 一层背景膜");
        assert!(popup_fills.iter().all(|op| op.layer_depth == 0));
    }

    #[test]
    fn layer_halo_is_included_in_per_node_dirty_expansion() {
        let (mut tree, _renders) = halo_tree();
        tree.invalidate("halo");
        assert!(!tree.dirty().is_full());
        assert!(
            tree.dirty().intersects(Rect::new(70.0, 30.0, 1.0, 1.0)),
            "blur halo 超出节点矩形，仍必须进入脏区"
        );
        assert!(
            !tree.dirty().intersects(Rect::new(90.0, 30.0, 1.0, 1.0)),
            "不得把脏区扩到声明 halo 之外"
        );
    }

    #[test]
    fn removed_and_moved_nodes_keep_old_halo_margin_in_dirty_region() {
        let (mut tree, _renders) = halo_tree();
        let halo_key = crate::layout::id_key("halo");
        let root_key = crate::layout::id_key("halo-root");
        let old_rect = Rect::new(20.0, 20.0, 40.0, 40.0);
        let mut before = FastMap::default();
        before.insert(
            halo_key,
            NodeData {
                rect: old_rect,
                ink: 12.0,
            },
        );
        before.insert(
            root_key,
            NodeData {
                rect: Rect::new(0.0, 0.0, 200.0, 100.0),
                ink: 2.0,
            },
        );

        tree.nodes.remove(&halo_key);
        tree.mark_moved_map(&before);
        assert!(
            tree.dirty().intersects(Rect::new(70.0, 30.0, 1.0, 1.0)),
            "节点消失时必须按旧 ink 边距扩展脏区，否则 halo 残影留在屏幕上"
        );
        assert!(
            !tree.dirty().intersects(Rect::new(80.0, 30.0, 1.0, 1.0)),
            "旧 halo 之外不得被无谓扩展"
        );

        tree.dirty.clear();
        tree.nodes.insert(
            halo_key,
            NodeData {
                rect: Rect::new(100.0, 20.0, 40.0, 40.0),
                ink: 4.0,
            },
        );
        tree.mark_moved_map(&before);
        assert!(
            tree.dirty().intersects(Rect::new(8.0, 30.0, 1.0, 1.0)),
            "移动后的旧位置必须按旧 ink 边距（12px）清理，不能只按新边距"
        );
    }

    #[test]
    fn partial_dirty_inside_blur_halo_selects_layer_widget() {
        let (mut tree, renders) = halo_tree();
        tree.invalidate_rect(Rect::new(70.0, 30.0, 1.0, 1.0));
        assert!(!tree.dirty().is_full());
        let child_rect = Rect::new(20.0, 20.0, 40.0, 40.0);
        assert!(
            !tree.dirty().intersects(child_rect),
            "前置：本次脏区只与 halo 相交，不碰节点 rect"
        );

        let mut ctx = RecordingCtx::new(200.0, 100.0);
        ctx.accept_layers = true;
        tree.render(&mut ctx);

        assert_eq!(renders.get(), 2, "halo 命中时必须重绘图层控件");
        assert_eq!(ctx.layers.len(), 1);
        assert_eq!(ctx.layers[0].gaussian_blur, 4.0);
        let fill = ctx
            .ops
            .iter()
            .find(|op| op.kind == "fill" && op.rect == child_rect)
            .expect("图层内容必须被绘制");
        assert_eq!(fill.layer_depth, 1);
        let clip = fill.clip.expect("局部重绘必须带脏区 clip");
        assert!(
            !clip.intersect(Rect::new(70.0, 30.0, 1.0, 1.0)).is_empty(),
            "重绘 clip 必须覆盖 halo 脏点: {clip:?}"
        );
    }

    fn expanded_clipped(rect: Rect, margin: f32, viewport: Rect) -> Rect {
        Rect::new(
            rect.x - margin,
            rect.y - margin,
            rect.w + 2.0 * margin,
            rect.h + 2.0 * margin,
        )
        .intersect(viewport)
    }

    #[test]
    fn closing_popup_clears_root_and_descendant_ink_overflow_halo() {
        let mut tree = laid_out_tree();
        let mut panel = ShadowPanel::new("shadow-popup", 14.0, Size::new(80.0, 50.0));
        panel.kids.push(Box::new(HaloChild {
            rect: Rect::ZERO,
            renders: Rc::new(std::cell::Cell::new(0)),
            sigma: 4.0,
            halo: 18.0,
        }));
        assert!(tree.open_popup(Box::new(panel), Rect::new(40.0, 20.0, 10.0, 10.0)));
        tree.layout(Size::new(200.0, 100.0), &RecordingCtx::new(200.0, 100.0));
        let mut sink = RecordingCtx::new(200.0, 100.0);
        tree.render(&mut sink);

        let popup_rect = tree.popup_rect("shadow-popup").expect("浮层矩形");
        assert!(tree.close_popup("shadow-popup"));
        let viewport = Rect::new(0.0, 0.0, 200.0, 100.0);
        let expected = expanded_clipped(popup_rect, 18.0, viewport);
        assert_eq!(
            tree.dirty.rects(),
            &[expected],
            "关闭浮层必须按根/后代中最大的 ink_overflow 清理阴影 halo"
        );
    }

    #[test]
    fn closing_all_popups_uses_each_popup_subtree_halo() {
        let mut tree = laid_out_tree();
        let panel_a = ShadowPanel::new("popup-a", 14.0, Size::new(60.0, 40.0));
        let panel_b = ShadowPanel::new("popup-b", 6.0, Size::new(70.0, 40.0));
        assert!(tree.open_popup(Box::new(panel_a), Rect::new(10.0, 10.0, 10.0, 10.0)));
        assert!(tree.open_popup(Box::new(panel_b), Rect::new(110.0, 50.0, 10.0, 10.0)));
        tree.layout(Size::new(200.0, 100.0), &RecordingCtx::new(200.0, 100.0));
        let mut sink = RecordingCtx::new(200.0, 100.0);
        tree.render(&mut sink);

        let rect_a = tree.popup_rect("popup-a").expect("popup-a 矩形");
        let rect_b = tree.popup_rect("popup-b").expect("popup-b 矩形");
        assert_eq!(tree.close_all_popups(), 2);
        let viewport = Rect::new(0.0, 0.0, 200.0, 100.0);
        let expected_a = expanded_clipped(rect_a, 14.0, viewport);
        let expected_b = expanded_clipped(rect_b, 6.0, viewport);
        assert_eq!(
            tree.dirty.rects().len(),
            2,
            "两个浮层的清理矩形不应合并：{:?}",
            tree.dirty.rects()
        );
        assert!(tree.dirty.rects().contains(&expected_a));
        assert!(tree.dirty.rects().contains(&expected_b));
    }

    #[test]
    fn moving_popup_keeps_theme_halo_in_dirty_region() {
        let mut tree = laid_out_tree();
        let panel = ShadowPanel::new("mover", 14.0, Size::new(40.0, 20.0));
        let size = Rc::clone(&panel.size);
        assert!(tree.open_popup(Box::new(panel), Rect::new(150.0, 20.0, 20.0, 10.0)));
        tree.layout(Size::new(200.0, 100.0), &RecordingCtx::new(200.0, 100.0));
        let old = tree.popup_rect("mover").expect("首轮浮层矩形");
        let mut sink = RecordingCtx::new(200.0, 100.0);
        tree.render(&mut sink);

        size.set(Size::new(80.0, 40.0));
        tree.layout(Size::new(200.0, 100.0), &RecordingCtx::new(200.0, 100.0));
        let new = tree.popup_rect("mover").expect("次轮浮层矩形");
        assert_ne!(old, new, "尺寸增大应触发 place_popup 重定位");
        let viewport = Rect::new(0.0, 0.0, 200.0, 100.0);
        let expected = expanded_clipped(old.union(new), 14.0, viewport);
        assert!(
            tree.dirty.rects().contains(&expected),
            "浮层移动需按 ink_overflow 覆盖旧∪新阴影 halo：dirty={:?} expected={expected:?}",
            tree.dirty.rects()
        );
    }

    /// 只改度量身份（DPI/字体代次），视口保持不变。
    struct MetricIdentityProbe {
        scale: f32,
        generation: crate::FontGeneration,
    }

    impl crate::widget::TextMetrics for MetricIdentityProbe {
        fn measure_text(&self, text: &str, style: &crate::TextStyle) -> Size {
            let px = style.size.unwrap_or(16.0);
            Size::new(text.chars().count() as f32 * px * 0.5, px)
        }
        fn line_height(&self, style: &crate::TextStyle) -> f32 {
            style.size.unwrap_or(16.0)
        }
        fn scale(&self) -> f32 {
            self.scale
        }
        fn font_generation(&self) -> crate::FontGeneration {
            self.generation
        }
    }

    #[test]
    fn metric_identity_change_relayouts_and_marks_the_whole_viewport_dirty() {
        let mut tree = tree_with_box();
        let viewport = Size::new(200.0, 100.0);
        let baseline = MetricIdentityProbe {
            scale: 1.0,
            generation: crate::FontGeneration::legacy(1),
        };
        tree.layout(viewport, &baseline);
        assert!(tree.dirty().is_full(), "首次布局必须整窗重绘");
        tree.render(&mut RecordingCtx::new(200.0, 100.0));
        assert!(tree.dirty().is_empty(), "渲染后脏区应清空");

        let scaled = MetricIdentityProbe {
            scale: 2.0,
            generation: crate::FontGeneration::legacy(1),
        };
        tree.layout(viewport, &scaled);
        assert!(
            !tree.layout_stats().skipped,
            "DPI 变化后即使视口不变也不能跳过布局"
        );
        assert!(
            tree.dirty().is_full(),
            "度量身份变化必须整窗重绘，不能只更新局部"
        );
        tree.render(&mut RecordingCtx::new(200.0, 100.0));

        let regenerated = MetricIdentityProbe {
            scale: 2.0,
            generation: crate::FontGeneration::legacy(2),
        };
        tree.layout(viewport, &regenerated);
        assert!(!tree.layout_stats().skipped, "字体代次变化后也不能跳过布局");
        assert!(tree.dirty().is_full());
        tree.render(&mut RecordingCtx::new(200.0, 100.0));

        tree.layout(viewport, &regenerated);
        assert!(
            tree.layout_stats().skipped,
            "身份稳定后同一视口必须恢复 O(1) 跳过"
        );
    }

    // ---- T1：子标脏后，父背景必须在脏区内被重画 ----

    #[test]
    fn t1_parent_background_is_repainted_inside_dirty_rect() {
        let mut tree = laid_out_tree();
        tree.invalidate("child");
        let mut ctx = RecordingCtx::new(200.0, 100.0);
        tree.render(&mut ctx);

        let child_rect = tree.rect_of("child").expect("child rect");
        let parent_fills: Vec<_> = ctx
            .fills()
            .into_iter()
            .filter(|o| o.rect.w >= 200.0)
            .collect();
        assert!(
            !parent_fills.is_empty(),
            "子标脏后父背景必须重画，否则局部重绘会留黑块"
        );
        for op in parent_fills {
            let clip = op.clip.expect("局部重绘时必须有剪裁区");
            assert!(
                !clip.intersect(child_rect).is_empty(),
                "父背景的剪裁区必须覆盖子的脏区"
            );
        }
    }

    // ---- T2：所有绘制都被限制在脏区内 ----

    #[test]
    fn t2_all_painting_is_clipped_to_dirty_rects() {
        let mut tree = laid_out_tree();
        tree.invalidate("child");
        // **先快照脏区**：`render()` 结束时会 `dirty.clear()`，渲染后再读必然是空的。
        let dirty_full = tree.dirty().is_full();
        let dirty = tree.dirty().rects().to_vec();
        let mut ctx = RecordingCtx::new(200.0, 100.0);
        tree.render(&mut ctx);

        assert!(!ctx.ops.is_empty(), "应该至少有一次绘制");
        // **真断言**：每一笔实际落笔区域（`op.rect ∩ clip`）都必须落在脏区并集内。
        //
        // 旧实现写的是 `... || !clip.is_empty()` —— 第三个析取恒真（push 的剪裁区
        // 本来就非空），于是把"按脏区裁剪"整段删掉这条也会绿。真正的回归不是
        // "clip 非空"，而是"画到脏区外面"。
        assert!(!dirty_full, "前置：这条用例要验证局部重绘，脏区不应是整窗");
        assert!(!dirty.is_empty(), "前置：应有一块脏区");
        for op in &ctx.ops {
            let clip = op.clip.expect("局部重绘的每次绘制都应带剪裁区");
            let painted = clip.intersect(op.rect);
            if painted.is_empty() {
                continue; // 完全被裁掉 = 没落笔
            }
            // 落笔区域必须被某一块脏区覆盖（允许分数坐标，用面积判定）
            // 落笔区域必须被某一块脏区覆盖（允许分数坐标，用面积判定）
            let covered = dirty.iter().any(|d| {
                let inter = d.intersect(painted);
                // 面积相等 ⇒ 这一笔完全落在该脏区内（允许浮点误差）
                !inter.is_empty() && ((inter.w * inter.h) - (painted.w * painted.h)).abs() < 0.01
            });
            assert!(
                covered,
                "这笔画到了脏区外面：落笔 {painted:?}，脏区 {dirty:?}"
            );
        }
    }

    // ---- T3：组件缩小后，旧区与新区都得进脏区 ----

    #[test]
    fn t3_shrinking_widget_marks_both_old_and_new_area() {
        let mut tree = laid_out_tree();
        let old = Rect::new(0.0, 0.0, 200.0, 100.0);
        tree.invalidate_rect(old);
        tree.invalidate_rect(Rect::new(0.0, 0.0, 120.0, 60.0));

        let dirty = tree.dirty();
        assert!(
            dirty.intersects(Rect::new(180.0, 90.0, 10.0, 5.0)),
            "旧区域（右下）必须仍在脏区内，否则缩小后留残影"
        );
        assert!(
            dirty.intersects(Rect::new(10.0, 10.0, 10.0, 10.0)),
            "新区域也必须在脏区内"
        );
    }

    // ---- T4：full 路径不加剪裁（与旧行为逐像素等价）----

    #[test]
    fn t4_full_dirty_paints_without_clip() {
        let mut tree = laid_out_tree();
        tree.invalidate_all();
        let mut ctx = RecordingCtx::new(200.0, 100.0);
        tree.render(&mut ctx);

        assert!(!ctx.ops.is_empty());
        for op in &ctx.ops {
            assert!(
                op.clip.is_none(),
                "full 重绘必须不带剪裁（否则与旧行为不等价）"
            );
        }
    }

    // ---- T5：脏区碎片超限自动降级为 full ----

    #[test]
    fn t5_too_many_dirty_rects_degrade_to_full() {
        let mut tree = laid_out_tree();
        // 间距 10px：每块外扩 2px 后仍互不重叠，才能稳定触发"碎片过多降级"
        for i in 0..(DirtyRegion::MAX_RECTS + 1) {
            let x = i as f32 * 10.0;
            tree.invalidate_rect(Rect::new(x, 0.0, 1.0, 1.0));
        }
        assert!(tree.dirty().is_full(), "碎片过多必须降级为 full");

        let mut ctx = RecordingCtx::new(200.0, 100.0);
        tree.render(&mut ctx);
        for op in &ctx.ops {
            assert!(op.clip.is_none(), "降级后应走无剪裁全量路径");
        }
    }

    // ---- T6：打开弹层必须整窗重绘 ----

    #[test]
    fn t6_opening_popup_forces_full_repaint() {
        let mut tree = laid_out_tree();
        // 先把脏区清成"局部"状态
        tree.invalidate("child");
        assert!(!tree.dirty().is_full(), "前提：应先处于局部脏区");

        let popup = PaintBox::new("popup", Color::rgba(0.9, 0.9, 0.2, 1.0), Vec::new());
        tree.open_popup(Box::new(popup), Rect::new(10.0, 10.0, 80.0, 40.0));

        assert!(
            tree.dirty().is_full(),
            "弹层打开后必须整窗重绘：局部剪裁下弹层会只画出一部分"
        );
    }

    // ---- T7：popup 动画完成帧必须整窗重绘 ----

    #[test]
    fn t7_popup_animation_completion_forces_full_repaint() {
        let mut tree = laid_out_tree();
        // 先把脏区清成"局部"状态
        tree.invalidate("child");
        assert!(!tree.dirty().is_full(), "前提：局部脏区");

        // 模拟一个 popup 开启动画：node = None，持续极短时间
        let key = crate::animation::key_of("popup-test");
        tree.animate(
            key,
            crate::animation::Animate::new(
                0.0,
                1.0,
                std::time::Duration::from_millis(1),
                crate::animation::Easing::Linear,
            ),
            None,
        );
        // 推进到完成
        let mut guard = 0;
        while tree.active_animation_count() > 0 && guard < 10 {
            tree.tick_animations(std::time::Duration::from_millis(10));
            guard += 1;
        }
        assert_eq!(tree.active_animation_count(), 0, "动画应已完成");
        assert!(
            tree.dirty().is_full(),
            "popup 动画完成帧必须整窗重绘，否则留下半透明残影"
        );
    }

    // ---- T11：零尺寸节点不画（全量帧也不画）----

    #[test]
    fn t11_empty_rect_node_never_renders_even_in_full_paint() {
        let rendered = Rc::new(std::cell::Cell::new(0usize));
        let child = ZeroBox {
            id: "zero".to_string(),
            rendered: Rc::clone(&rendered),
        };
        let root = PaintBox::new(
            "root",
            Color::rgba(0.1, 0.1, 0.1, 1.0),
            vec![Box::new(child)],
        );
        let mut tree = UiTree::new(Box::new(root));
        let metrics = RecordingCtx::new(200.0, 100.0);
        tree.layout(Size::new(200.0, 100.0), &metrics);

        // **全量帧**：paint_all = true，这是零矩形最容易被调到 render 的路径
        tree.invalidate_all();
        let mut ctx = RecordingCtx::new(200.0, 100.0);
        tree.render(&mut ctx);

        assert_eq!(
            rendered.get(),
            0,
            "零尺寸节点不应该被绘制（否则依赖后端剪裁兜底）"
        );
    }

    #[test]
    fn full_render_culls_offscreen_nodes_with_ink_and_ancestor_clip() {
        use crate::widget::{Constraints, RenderCtx, Semantics, Widget};
        use std::cell::RefCell;

        struct CullProbe {
            id: &'static str,
            rect: Rect,
            ink: Option<f32>,
            own_clip: Option<Rect>,
            log: Rc<RefCell<Vec<&'static str>>>,
        }

        impl Widget for CullProbe {
            fn id(&self) -> &str {
                self.id
            }

            fn measure(
                &mut self,
                _metrics: &dyn crate::widget::TextMetrics,
                constraints: Constraints,
                _cache: &mut LayoutCache,
            ) -> Size {
                constraints.constrain(Size::new(10.0, 10.0))
            }

            fn arrange(
                &mut self,
                rect: Rect,
                _metrics: &dyn crate::widget::TextMetrics,
                _cache: &mut LayoutCache,
            ) {
                self.rect = rect;
            }

            fn rect(&self) -> Rect {
                self.rect
            }

            fn clip(&self) -> Option<Rect> {
                self.own_clip
            }

            fn ink_overflow(&self, _metrics: &dyn crate::widget::TextMetrics) -> Option<f32> {
                self.ink
            }

            fn event(&mut self, _ctx: &mut EventCtx, _event: &UiEvent) -> EventResult {
                EventResult::Ignored
            }

            fn render(&mut self, _ctx: &mut dyn RenderCtx) {
                self.log.borrow_mut().push(self.id);
            }

            fn semantics(&self) -> Semantics {
                Semantics::default()
            }
        }

        struct CullRoot {
            rect: Rect,
            kids: Vec<Box<dyn Widget>>,
        }

        impl Widget for CullRoot {
            fn id(&self) -> &str {
                "root"
            }

            fn measure(
                &mut self,
                _metrics: &dyn crate::widget::TextMetrics,
                constraints: Constraints,
                _cache: &mut LayoutCache,
            ) -> Size {
                constraints.constrain(Size::new(200.0, 100.0))
            }

            fn arrange(
                &mut self,
                rect: Rect,
                metrics: &dyn crate::widget::TextMetrics,
                cache: &mut LayoutCache,
            ) {
                self.rect = rect;
                let placements = [
                    Rect::new(10.0, 10.0, 10.0, 10.0),
                    Rect::new(10.0, 150.0, 10.0, 10.0),
                    Rect::new(120.0, 10.0, 10.0, 10.0),
                    Rect::new(10.0, 105.0, 10.0, 10.0),
                    Rect::new(20.0, 20.0, 10.0, 10.0),
                ];
                for (child, rect) in self.kids.iter_mut().zip(placements) {
                    child.arrange(rect, metrics, cache);
                }
            }

            fn rect(&self) -> Rect {
                self.rect
            }

            fn clip(&self) -> Option<Rect> {
                Some(Rect::new(0.0, 0.0, 100.0, 150.0))
            }

            fn event(&mut self, _ctx: &mut EventCtx, _event: &UiEvent) -> EventResult {
                EventResult::Ignored
            }

            fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

            fn semantics(&self) -> Semantics {
                Semantics::default()
            }

            fn children(&self) -> &[Box<dyn Widget>] {
                &self.kids
            }

            fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
                Some(&mut self.kids)
            }
        }

        let log = Rc::new(RefCell::new(Vec::new()));
        let probe = |id, ink, own_clip| {
            Box::new(CullProbe {
                id,
                rect: Rect::ZERO,
                ink,
                own_clip,
                log: Rc::clone(&log),
            }) as Box<dyn Widget>
        };
        let root = CullRoot {
            rect: Rect::ZERO,
            kids: vec![
                probe("visible", None, None),
                probe("below-viewport", None, None),
                probe("outside-ancestor-clip", None, None),
                probe("ink-reaches-viewport", Some(20.0), None),
                probe(
                    "self-clip-does-not-hide-node",
                    None,
                    Some(Rect::new(500.0, 500.0, 1.0, 1.0)),
                ),
            ],
        };
        let mut tree = UiTree::new(Box::new(root));
        let metrics = RecordingCtx::new(200.0, 100.0);
        tree.layout(Size::new(200.0, 100.0), &metrics);
        tree.invalidate_all();
        let mut ctx = RecordingCtx::new(200.0, 100.0);
        tree.render(&mut ctx);

        assert_eq!(
            log.borrow().as_slice(),
            [
                "visible",
                "ink-reaches-viewport",
                "self-clip-does-not-hide-node"
            ],
            "整帧剔除必须保守保留祖先裁切、墨迹溢出与节点自身绘制"
        );
    }

    // ---- T12：悬停在容器上不标脏容器的整块矩形 ----
}

#[cfg(test)]
mod debug_query_tests {
    use super::*;
    use crate::event::{Key, Modifiers};
    use crate::json::Json;
    use crate::layout::LayoutCache;
    use crate::query::Query;
    use crate::widget::{Constraints, Cursor};

    struct Metrics;

    impl TextMetrics for Metrics {
        fn measure_text(&self, text: &str, _style: &crate::TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn line_height(&self, _style: &crate::TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    struct Node {
        id: String,
        rect: Rect,
        kids: Vec<Box<dyn Widget>>,
        label: String,
        value: String,
        sensitive: bool,
        open: bool,
        clip: Option<Rect>,
        child_clip: Option<Rect>,
        focusable: bool,
        wants_tab: bool,
        modal: bool,
        cursor: Cursor,
    }

    impl Node {
        fn new(id: &str, kids: Vec<Box<dyn Widget>>) -> Self {
            Self {
                id: id.to_string(),
                rect: Rect::ZERO,
                kids,
                label: id.to_string(),
                value: String::new(),
                sensitive: false,
                open: true,
                clip: None,
                child_clip: None,
                focusable: true,
                wants_tab: false,
                modal: false,
                cursor: Cursor::Default,
            }
        }

        fn secret(mut self, value: &str) -> Self {
            self.value = value.to_string();
            self.sensitive = true;
            self
        }

        fn clip_to(mut self, clip: Rect) -> Self {
            self.clip = Some(clip);
            self
        }

        fn child_clip(mut self, clip: Rect) -> Self {
            self.child_clip = Some(clip);
            self
        }

        fn with_cursor(mut self, cursor: Cursor) -> Self {
            self.cursor = cursor;
            self
        }

        fn not_focusable(mut self) -> Self {
            self.focusable = false;
            self
        }

        fn wants_tab_on(mut self) -> Self {
            self.wants_tab = true;
            self
        }

        fn modal_scope(mut self) -> Self {
            self.modal = true;
            self
        }
    }

    impl Widget for Node {
        fn id(&self) -> &str {
            &self.id
        }

        fn focusable(&self) -> bool {
            self.focusable
        }

        fn wants_tab(&self) -> bool {
            self.wants_tab
        }

        fn is_modal(&self) -> bool {
            self.modal
        }

        fn is_open(&self) -> bool {
            self.open
        }

        fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
            Some(self)
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(120.0, 40.0))
        }

        fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
            self.rect = rect;
            for (index, child) in self.kids.iter_mut().enumerate() {
                child.arrange(
                    Rect::new(
                        rect.x + 8.0,
                        rect.y + 8.0 + index as f32 * 24.0,
                        rect.w.max(1.0) - 16.0,
                        20.0,
                    ),
                    metrics,
                    cache,
                );
            }
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn children(&self) -> &[Box<dyn Widget>] {
            &self.kids
        }

        fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
            Some(&mut self.kids)
        }

        fn children_clip(&self, _cell_rect: Rect) -> Option<Rect> {
            self.child_clip
        }

        fn clip(&self) -> Option<Rect> {
            self.clip
        }

        fn cursor_at(&self, _pos: Pos) -> Cursor {
            self.cursor
        }

        fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
            if matches!(event, UiEvent::Focus(true)) {
                ctx.set_ime_candidate(Pos::new(17.0, 29.0));
            }
            EventResult::Ignored
        }

        fn ime_anchor(&self) -> Option<Pos> {
            (self.id == "caret").then_some(Pos::new(11.0, 13.0))
        }

        fn ime_caret_rect(&self) -> Option<Rect> {
            (self.id == "caret").then_some(Rect::new(11.0, 13.0, 2.0, 20.0))
        }

        fn ime_text_store_snapshot(
            &self,
            capabilities: TextStoreCapabilities,
        ) -> Option<TextStoreSnapshot> {
            (self.id == "caret").then(|| {
                TextStoreSnapshot::capture(
                    crate::text_store::TextStoreRevision::new(9),
                    "ab",
                    0..2,
                    crate::text_edit::DocumentSelection::new(1, 1),
                    true,
                    false,
                    capabilities,
                )
                .expect("valid test snapshot")
            })
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn semantics(&self) -> Semantics {
            Semantics::default()
                .label(self.label.clone())
                .value(self.value.clone())
                .sensitive(self.sensitive)
                .exposed(true)
        }
    }

    fn focus_tree(ids: &[&str]) -> UiTree {
        let kids = ids
            .iter()
            .map(|id| Box::new(Node::new(id, Vec::new())) as Box<dyn Widget>)
            .collect();
        let root = Node::new("root", kids);
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(320.0, 200.0), &Metrics);
        tree
    }

    fn focus_id(tree: &mut UiTree, id: &str) {
        assert!(
            tree.set_focus(Some(id.to_string())).is_ok(),
            "set_focus({id}) failed"
        );
    }

    #[test]
    fn popup_hit_and_cursor_respect_inherited_children_clip() {
        let mut tree = focus_tree(&["main"]);
        let popup = Node::new(
            "popup",
            vec![
                Box::new(Node::new("visible-child", Vec::new())),
                Box::new(Node::new("clipped-child", Vec::new()).with_cursor(Cursor::Pointer)),
            ],
        )
        .child_clip(Rect::new(0.0, 0.0, 320.0, 80.0));

        assert!(tree.open_popup(Box::new(popup), Rect::new(10.0, 10.0, 120.0, 40.0)));
        tree.layout(Size::new(320.0, 200.0), &Metrics);
        assert_eq!(tree.popups[0].rect, Rect::new(10.0, 50.0, 120.0, 40.0));

        let visible_pos = Pos::new(60.0, 65.0);
        let clipped_pos = Pos::new(60.0, 85.0);
        assert_eq!(tree.hit_test(visible_pos).as_deref(), Some("visible-child"));
        assert_eq!(
            tree.hit_test(clipped_pos).as_deref(),
            Some("popup"),
            "被 children_clip 裁掉的浮层子项不得获得命中"
        );
        assert_eq!(
            tree.cursor_at(clipped_pos),
            Cursor::Default,
            "被裁剪的浮层子项不得贡献光标"
        );
    }

    #[test]
    fn focus_scope_does_not_steal_focus_from_popup_on_layout() {
        let root = Node::new(
            "root",
            vec![
                Box::new(Node::new(
                    "panel",
                    vec![
                        Box::new(Node::new("inside-a", Vec::new())),
                        Box::new(Node::new("inside-b", Vec::new())),
                    ],
                )),
                Box::new(Node::new("outside", Vec::new())),
            ],
        );
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(320.0, 200.0), &Metrics);
        focus_id(&mut tree, "inside-a");
        assert!(tree.push_focus_scope("panel", "panel"));

        let popup = Node::new(
            "popup",
            vec![
                Box::new(Node::new("popup-a", Vec::new())),
                Box::new(Node::new("popup-b", Vec::new())),
            ],
        )
        .not_focusable();
        assert!(tree.open_popup(Box::new(popup), Rect::new(10.0, 10.0, 120.0, 40.0)));
        assert_eq!(tree.focus(), Some("popup-a"));

        tree.layout(Size::new(320.0, 200.0), &Metrics);
        assert_eq!(
            tree.focus(),
            Some("popup-a"),
            "主树作用域校正不得在下一次 layout 抢走浮层焦点"
        );
        assert_eq!(tree.active_focus_scope(), Some("panel"));

        tree.dispatch(&tab_event(false, false, false));
        assert_eq!(tree.focus(), Some("popup-b"));
    }

    #[test]
    fn replace_root_restores_background_focus_after_closing_focused_popup() {
        let mut tree = focus_tree(&["trigger"]);
        focus_id(&mut tree, "trigger");

        let popup =
            Node::new("popup", vec![Box::new(Node::new("popup-item", Vec::new()))]).not_focusable();
        assert!(tree.open_popup(Box::new(popup), Rect::new(10.0, 10.0, 120.0, 40.0)));
        assert_eq!(
            tree.focus(),
            Some("popup-item"),
            "前置：打开浮层后焦点必须进入浮层"
        );

        let replacement = Node::new("root", vec![Box::new(Node::new("trigger", Vec::new()))]);
        assert!(tree.replace_root(Box::new(replacement)));
        assert!(!tree.has_popup());
        assert_eq!(
            tree.focus(),
            Some("trigger"),
            "整树替换应先完成浮层关闭与背景焦点恢复，再把恢复结果迁移到新树"
        );
    }

    #[test]
    fn focused_ime_caret_rect_reads_only_the_focused_widget() {
        let root = Node::new(
            "root",
            vec![
                Box::new(Node::new("caret", Vec::new())),
                Box::new(Node::new("plain", Vec::new())),
            ],
        );
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(320.0, 200.0), &Metrics);

        assert_eq!(tree.focused_ime_anchor(), None);
        assert_eq!(tree.focused_ime_caret_rect(), None);
        assert_eq!(
            tree.focused_ime_text_store_snapshot(TextStoreCapabilities::READ_ONLY_SURROUNDING),
            None
        );

        focus_id(&mut tree, "caret");
        assert_eq!(tree.focused_ime_anchor(), Some(Pos::new(11.0, 13.0)));
        assert_eq!(
            tree.focused_ime_caret_rect(),
            Some(Rect::new(11.0, 13.0, 2.0, 20.0))
        );
        let snapshot = tree
            .focused_ime_text_store_snapshot(TextStoreCapabilities::READ_ONLY_SURROUNDING)
            .expect("focused text widget snapshot");
        assert_eq!(snapshot.revision().get(), 9);
        assert_eq!(snapshot.text(), "ab");
        assert_eq!(snapshot.selection().cursor(), 1);

        focus_id(&mut tree, "plain");
        assert_eq!(tree.focused_ime_anchor(), None);
        assert_eq!(
            tree.focused_ime_caret_rect(),
            None,
            "默认控件没有完整 caret 矩形时不得退化成点或伪造高度"
        );
        assert_eq!(
            tree.focused_ime_text_store_snapshot(TextStoreCapabilities::READ_ONLY_SURROUNDING),
            None,
            "默认控件没有文本存储快照时不得伪造 surrounding text"
        );
    }

    fn tab_event(repeat: bool, shift: bool, ctrl: bool) -> UiEvent {
        let modifiers = Modifiers {
            shift,
            ctrl,
            ..Modifiers::default()
        };
        if repeat {
            UiEvent::KeyRepeat {
                key: Key::Tab,
                modifiers,
            }
        } else {
            UiEvent::Key {
                key: Key::Tab,
                modifiers,
            }
        }
    }

    #[test]
    fn debug_query_is_read_only_redacted_and_ordered_main_then_open_popups() {
        let sensitive = Node::new("main-sensitive", Vec::new()).secret("QUERY_SECRET_VALUE");
        let root = Node::new("main", vec![Box::new(sensitive)]);
        let mut tree = UiTree::new(Box::new(root));
        let metrics = Metrics;
        tree.layout(Size::new(320.0, 200.0), &metrics);

        let popup_a = Node::new(
            "popup-a",
            vec![Box::new(Node::new("popup-a-child", Vec::new()))],
        );
        let popup_b = Node::new("popup-b", Vec::new());
        assert!(tree.open_popup(Box::new(popup_a), Rect::new(20.0, 20.0, 120.0, 60.0)));
        assert!(tree.open_popup(Box::new(popup_b), Rect::new(40.0, 40.0, 120.0, 60.0)));
        tree.layout(Size::new(320.0, 200.0), &metrics);
        assert!(tree.set_focus(Some("main-sensitive".to_string())).is_ok());

        // 只读契约不能只看 JSON：直接抓住 IME 候选、脏区、布局缓存与索引表，
        // 防止查询意外消费 pending IME（take_pending_ime）或触发布局/索引重建。
        let ime_before = tree.pending_ime;
        assert!(
            ime_before.is_some(),
            "焦点事件应留下 IME 候选点，供后续只读断言"
        );
        let ime_owner_before = tree.pending_ime_owner.clone();
        let dirty_full_before = tree.dirty.is_full();
        let dirty_rects_before = tree.dirty.rects().to_vec();
        let layout_stats_before = tree.layout_stats();
        let layout_requested_before = tree.layout_requested;
        let node_index_before = tree.nodes.len();

        let before = tree.debug_snapshot_json().dump();
        let secrets = tree.debug_query_nodes(&Query::parse("value~=QUERY_SECRET").unwrap(), 20);
        assert!(secrets.is_empty(), "敏感节点的真实 value 不得参与匹配");

        let redacted = tree.debug_query_nodes(&Query::parse("value~=redacted").unwrap(), 20);
        assert_eq!(redacted.len(), 1);
        assert_eq!(redacted[0].id, "main-sensitive");
        assert!(redacted[0].sensitive);
        assert!(redacted[0].focused);
        assert_eq!(redacted[0].origin, DebugNodeOrigin::Main);

        let ordered = tree.debug_query_nodes(&Query::parse("").unwrap(), 3);
        assert_eq!(
            ordered
                .iter()
                .map(|node| node.id.as_str())
                .collect::<Vec<_>>(),
            vec!["main", "main-sensitive", "popup-a"]
        );
        assert_eq!(
            ordered[2].origin,
            DebugNodeOrigin::Popup {
                id: "popup-a".to_string(),
                z_index: 0
            }
        );

        let popup_child = tree.debug_query_nodes(&Query::parse("id=popup-a-child").unwrap(), 1);
        assert_eq!(popup_child.len(), 1);
        assert_eq!(
            popup_child[0].origin,
            DebugNodeOrigin::Popup {
                id: "popup-a".to_string(),
                z_index: 0
            }
        );
        let popup_b = tree.debug_query_nodes(&Query::parse("id=popup-b").unwrap(), 1);
        assert_eq!(
            popup_b[0].origin,
            DebugNodeOrigin::Popup {
                id: "popup-b".to_string(),
                z_index: 1
            }
        );
        assert_eq!(
            tree.debug_query_nodes(&Query::parse("limit=1").unwrap(), 20)
                .len(),
            1,
            "选择器 limit 必须进一步收紧调用方上限"
        );
        assert!(
            tree.debug_query_nodes(&Query::parse("").unwrap(), 0)
                .is_empty(),
            "limit=0 必须返回空结果"
        );

        let after = tree.debug_snapshot_json().dump();
        assert_eq!(
            before, after,
            "查询不得改变焦点、脏区、布局、IME 候选点或浮层 generation"
        );
        assert_eq!(tree.focus(), Some("main-sensitive"));
        assert_eq!(tree.pending_ime, ime_before, "查询不得消费 pending IME");
        assert_eq!(
            tree.pending_ime_owner, ime_owner_before,
            "查询不得改变 pending IME owner"
        );
        assert_eq!(
            tree.dirty.is_full(),
            dirty_full_before,
            "查询不得改全量脏标记"
        );
        assert_eq!(
            tree.dirty.rects(),
            dirty_rects_before.as_slice(),
            "查询不得修改脏矩形"
        );
        assert_eq!(
            tree.layout_stats(),
            layout_stats_before,
            "查询不得触发布局测量/arrange"
        );
        assert_eq!(
            tree.layout_requested, layout_requested_before,
            "查询不得请求下一帧重排"
        );
        assert_eq!(
            tree.nodes.len(),
            node_index_before,
            "查询不得重建节点索引表"
        );
    }

    #[test]
    fn debug_inspect_exports_parents_visibility_and_redaction_without_mutation() {
        let sensitive = Node::new("main-sensitive", Vec::new()).secret("INSPECT_SECRET");
        let root = Node::new("main", vec![Box::new(sensitive)]);
        let mut tree = UiTree::new(Box::new(root));
        let metrics = Metrics;
        tree.layout(Size::new(320.0, 200.0), &metrics);

        let popup = Node::new(
            "popup-a",
            vec![Box::new(Node::new("popup-a-child", Vec::new()))],
        );
        assert!(tree.open_popup(Box::new(popup), Rect::new(20.0, 30.0, 120.0, 60.0)));
        tree.layout(Size::new(320.0, 200.0), &metrics);
        assert!(tree.set_focus(Some("main-sensitive".to_string())).is_ok());

        let before = tree.debug_snapshot_json().dump();
        let nodes = tree.debug_inspect_nodes(16);
        let after = tree.debug_snapshot_json().dump();
        assert_eq!(before, after, "Inspector 导出必须只读");

        assert_eq!(
            nodes
                .iter()
                .map(|node| node.id.as_str())
                .collect::<Vec<_>>(),
            vec!["main", "main-sensitive", "popup-a", "popup-a-child"]
        );

        let root_node = &nodes[0];
        assert_eq!(root_node.depth, 0);
        assert_eq!(root_node.parent, None);
        assert_eq!(root_node.origin, DebugNodeOrigin::Main);
        assert!(root_node.open);
        assert_eq!(root_node.visible_rect, root_node.rect);

        let secret = &nodes[1];
        assert_eq!(secret.parent.as_deref(), Some("main"));
        assert_eq!(secret.depth, 1);
        assert!(secret.focused);
        assert!(secret.focusable);
        assert!(secret.sensitive);
        assert_eq!(secret.label, "<redacted>");
        assert!(
            !format!("{secret:?}").contains("INSPECT_SECRET"),
            "脱敏节点不得旁路携带真实值"
        );

        let popup_root = &nodes[2];
        assert_eq!(popup_root.rect.x, 20.0);
        assert!(popup_root.rect.y >= 30.0);
        assert_eq!(popup_root.rect.w, 120.0);
        assert!(popup_root.rect.h > 0.0);
        assert_eq!(
            popup_root.origin,
            DebugNodeOrigin::Popup {
                id: "popup-a".to_string(),
                z_index: 0
            }
        );
        assert_eq!(nodes[3].parent.as_deref(), Some("popup-a"));
        assert_eq!(nodes[3].depth, 1);

        assert!(tree.debug_inspect_nodes(0).is_empty());
        assert_eq!(tree.debug_inspect_nodes(2).len(), 2);
    }

    #[test]
    fn debug_inspect_accumulates_ancestor_and_child_clips() {
        let clipped_leaf = Node::new("clipped-leaf", Vec::new());
        let scroll = Node::new("scroll", vec![Box::new(clipped_leaf)])
            .clip_to(Rect::new(8.0, 8.0, 96.0, 20.0));
        let cell_leaf = Node::new("cell-leaf", Vec::new());
        let cell = Node::new("cell-parent", vec![Box::new(cell_leaf)])
            .child_clip(Rect::new(8.0, 32.0, 40.0, 20.0));
        let root = Node::new("root", vec![Box::new(scroll), Box::new(cell)]);
        let mut tree = UiTree::new(Box::new(root));
        let metrics = Metrics;
        tree.layout(Size::new(320.0, 200.0), &metrics);

        let nodes = tree.debug_inspect_nodes(16);
        let by_id = |id: &str| {
            nodes
                .iter()
                .find(|node| node.id == id)
                .unwrap_or_else(|| panic!("missing {id}"))
        };

        let scroll = by_id("scroll");
        assert_eq!(scroll.clip, Some(Rect::new(8.0, 8.0, 96.0, 20.0)));
        assert_eq!(scroll.visible_rect, Rect::new(8.0, 8.0, 96.0, 20.0));

        // 叶子自身 rect 是 16..304；祖先 scroll 的 clip 把它截到 16..104。
        let clipped_leaf = by_id("clipped-leaf");
        assert_eq!(clipped_leaf.rect, Rect::new(16.0, 16.0, 288.0, 20.0));
        assert_eq!(clipped_leaf.visible_rect, Rect::new(16.0, 16.0, 88.0, 12.0));

        // Grid 风格逐子裁切同样必须进入可见矩形。
        let cell_leaf = by_id("cell-leaf");
        assert_eq!(cell_leaf.visible_rect, Rect::new(16.0, 40.0, 32.0, 12.0));
    }

    #[test]
    fn debug_query_popup_z_matches_diagnostics_with_closed_popup_retained() {
        let mut tree = UiTree::new(Box::new(Node::new("root", Vec::new())));
        assert!(tree.open_popup(
            Box::new(Node::new("popup-a", Vec::new())),
            Rect::new(20.0, 20.0, 120.0, 60.0)
        ));
        assert!(tree.open_popup(
            Box::new(Node::new("popup-b", Vec::new())),
            Rect::new(40.0, 40.0, 120.0, 60.0)
        ));
        tree.layout(Size::new(320.0, 200.0), &Metrics);
        // 关闭中的 popup 会保留到下一次输入 sweep；此处必须仍能保持 z 一致。
        tree.node_as_mut::<Node>("popup-a")
            .expect("popup-a root")
            .open = false;

        let nodes = tree.debug_query_nodes(&Query::parse("id=popup-b").unwrap(), 2);
        assert_eq!(nodes.len(), 1);
        let query_z = match nodes[0].origin {
            DebugNodeOrigin::Popup { z_index, .. } => z_index,
            DebugNodeOrigin::Main => panic!("popup-b 必须来自 popup"),
        };

        let diagnostics = tree.debug_snapshot_json();
        let popups = match diagnostics.get("popups").expect("popups") {
            Json::Arr(items) => items,
            _ => panic!("popups 必须是数组"),
        };
        let popup_b = popups
            .iter()
            .find(|popup| popup.get("id").and_then(Json::as_str) == Some("popup-b"))
            .expect("popup-b diagnostics");
        let diag_z = popup_b.get("z").and_then(Json::as_f64).expect("popup-b z") as u32;

        assert_eq!(query_z, diag_z, "query 与 diagnostics 的 popup z 必须一致");
        assert_eq!(query_z, 0, "关闭中的 popup 不得占据可见 z 序号");
    }

    #[test]
    fn debug_query_limit_is_capped() {
        let kids: Vec<Box<dyn Widget>> = (0..DEBUG_QUERY_MAX_LIMIT + 8)
            .map(|index| Box::new(Node::new(&format!("n{index}"), Vec::new())) as Box<dyn Widget>)
            .collect();
        let tree = UiTree::new(Box::new(Node::new("root", kids)));
        let nodes = tree.debug_query_nodes(&Query::parse("").unwrap(), usize::MAX);
        assert_eq!(nodes.len(), DEBUG_QUERY_MAX_LIMIT);
    }

    #[test]
    fn debug_query_visited_budget_caps_non_matching_traversal() {
        let kids: Vec<Box<dyn Widget>> = (0..8)
            .map(|index| Box::new(Node::new(&format!("n{index}"), Vec::new())) as Box<dyn Widget>)
            .collect();
        let tree = UiTree::new(Box::new(Node::new("root", kids)));

        let (nodes, visited) = tree.debug_query_nodes_with_budget(
            &Query::parse("id=does-not-exist").unwrap(),
            usize::MAX,
            3,
        );
        assert!(nodes.is_empty());
        assert_eq!(
            visited, 3,
            "遍历预算必须在访问 3 个节点后停止，而不是只看命中数"
        );

        let (nodes, visited) = tree.debug_query_nodes_with_budget(
            &Query::parse("").unwrap(),
            0,
            DEBUG_QUERY_MAX_VISITED,
        );
        assert!(nodes.is_empty());
        assert_eq!(visited, 0, "limit=0 必须在遍历前直接返回");
    }

    #[test]
    fn debug_query_zero_rect_popup_keeps_open_z_semantics() {
        let mut tree = UiTree::new(Box::new(Node::new("root", Vec::new())));
        assert!(tree.open_popup(Box::new(Node::new("zero-popup", Vec::new())), Rect::ZERO));
        tree.layout(Size::new(320.0, 200.0), &Metrics);
        // 模拟“打开但尚未布局 / 被裁剪为零矩形”的 popup。
        tree.popups[0].rect = Rect::ZERO;

        let nodes = tree.debug_query_nodes(&Query::parse("id=zero-popup").unwrap(), 1);
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].rect, Rect::ZERO);
        let z = match nodes[0].origin {
            DebugNodeOrigin::Popup { z_index, .. } => z_index,
            DebugNodeOrigin::Main => panic!("zero-popup 必须来自 popup"),
        };
        assert_eq!(z, 0, "零矩形 popup 仍按打开顺序占 z 序号");

        let diagnostics = tree.debug_snapshot_json();
        let popups = match diagnostics.get("popups").expect("popups") {
            Json::Arr(items) => items,
            _ => panic!("popups 必须是数组"),
        };
        assert_eq!(popups.len(), 1);
        assert_eq!(popups[0].get("z").and_then(Json::as_f64), Some(0.0));
        let rect = popups[0].get("rect").expect("popup rect");
        assert_eq!(rect.get("w").and_then(Json::as_f64), Some(0.0));
        assert_eq!(rect.get("h").and_then(Json::as_f64), Some(0.0));
    }

    #[test]
    fn tab_consumed_without_focusable_items_is_false() {
        let root = Node::new("root", Vec::new()).not_focusable();
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(320.0, 200.0), &Metrics);

        assert_eq!(tree.focus_order_len(), 0);
        assert!(tree.focus().is_none());
        assert!(!tree.tab_consumed(false, false));
        assert!(!tree.tab_consumed(true, false));
    }

    #[test]
    fn tab_consumed_with_focusable_items_but_no_focus_is_true() {
        let tree = focus_tree(&["first", "last"]);

        assert!(tree.focus().is_none());
        assert!(tree.focus_order_len() > 0);
        assert!(tree.tab_consumed(false, false));
        assert!(tree.tab_consumed(true, false));
    }

    #[test]
    fn tab_consumed_only_releases_tab_at_focus_order_edges() {
        let mut tree = focus_tree(&["first", "middle", "last"]);
        assert_eq!(tree.focus_order_len(), 4);

        focus_id(&mut tree, "root");
        assert!(!tree.tab_consumed(true, false));
        assert!(tree.tab_consumed(false, false));

        focus_id(&mut tree, "middle");
        assert!(tree.tab_consumed(false, false));
        assert!(tree.tab_consumed(true, false));

        focus_id(&mut tree, "last");
        assert!(!tree.tab_consumed(false, false));
        assert!(tree.tab_consumed(true, false));
    }

    #[test]
    fn ctrl_tab_only_traverses_with_a_different_target() {
        let mut tree = focus_tree(&["first", "middle", "last"]);

        focus_id(&mut tree, "root");
        assert_eq!(tree.tab_route(true, true, 0), TabRoute::Leave);

        focus_id(&mut tree, "middle");
        assert_eq!(tree.tab_route(false, true, 0), TabRoute::Traverse);

        focus_id(&mut tree, "last");
        assert_eq!(tree.tab_route(false, true, 0), TabRoute::Leave);
    }

    #[test]
    fn tab_consumed_respects_focused_widget_wants_tab() {
        let root = Node::new(
            "root",
            vec![
                Box::new(Node::new("first", Vec::new())),
                Box::new(Node::new("last", Vec::new()).wants_tab_on()),
            ],
        );
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(320.0, 200.0), &Metrics);
        focus_id(&mut tree, "last");

        // “last + Tab”本应放行，但焦点控件声明自己消费 Tab。
        assert!(tree.tab_consumed(false, false));
        assert!(tree.tab_consumed(true, false));
    }

    #[test]
    fn tab_consumed_modal_popup_is_true() {
        let mut tree = focus_tree(&["main"]);
        assert!(tree.open_modal_popup(
            Box::new(Node::new(
                "modal",
                vec![Box::new(Node::new("modal-child", Vec::new()))],
            )),
            Rect::new(20.0, 20.0, 200.0, 120.0),
        ));
        tree.layout(Size::new(320.0, 200.0), &Metrics);

        assert!(tree.modal_popup().is_some());
        assert!(tree.tab_consumed(false, false));
        assert!(tree.tab_consumed(true, false));
    }

    #[test]
    fn tab_consumed_modal_root_is_true() {
        let root = Node::new(
            "modal-root",
            vec![Box::new(Node::new("modal-child", Vec::new()))],
        )
        .modal_scope();
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(320.0, 200.0), &Metrics);

        assert!(tree.modal_root.is_some());
        assert!(tree.tab_consumed(false, false));
        assert!(tree.tab_consumed(true, false));
    }

    #[test]
    fn tab_route_and_dispatch_keep_non_modal_popup_focus_inside_popup() {
        let mut tree = focus_tree(&["main"]);
        assert!(tree.open_popup(
            Box::new(Node::new(
                "popup",
                vec![
                    Box::new(Node::new("popup-a", Vec::new())),
                    Box::new(Node::new("popup-b", Vec::new())),
                ],
            )),
            Rect::new(20.0, 20.0, 120.0, 80.0),
        ));
        tree.layout(Size::new(320.0, 200.0), &Metrics);

        assert_eq!(tree.focus(), Some("popup"));
        assert_eq!(tree.tab_route(false, false, 0), TabRoute::Traverse);
        assert_eq!(tree.tab_route(false, true, 0), TabRoute::Traverse);

        tree.dispatch(&tab_event(false, false, false));
        assert_eq!(tree.focus(), Some("popup-a"));
        tree.dispatch(&tab_event(false, false, false));
        assert_eq!(tree.focus(), Some("popup-b"));
        tree.dispatch(&tab_event(false, true, false));
        assert_eq!(tree.focus(), Some("popup-a"));
    }

    #[test]
    fn ctrl_tab_with_single_wants_tab_widget_leaves() {
        let root = Node::new(
            "root",
            vec![Box::new(Node::new("editor", Vec::new()).wants_tab_on())],
        )
        .not_focusable();
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(320.0, 200.0), &Metrics);
        focus_id(&mut tree, "editor");

        assert_eq!(tree.tab_route(false, true, 0), TabRoute::Leave);
        assert_eq!(tree.tab_route(true, true, 0), TabRoute::Leave);
        assert!(!tree.tab_consumed(false, true));
    }

    #[test]
    fn ctrl_tab_with_single_popup_item_leaves() {
        let mut tree = focus_tree(&["main"]);
        assert!(tree.open_popup(
            Box::new(Node::new("popup", Vec::new())),
            Rect::new(20.0, 20.0, 120.0, 80.0),
        ));
        tree.layout(Size::new(320.0, 200.0), &Metrics);

        assert_eq!(tree.focus(), Some("popup"));
        assert_eq!(tree.tab_route(false, true, 0), TabRoute::Leave);
        assert_eq!(tree.tab_route(false, false, 0), TabRoute::Leave);
    }

    #[test]
    fn popup_focused_widget_wants_tab_routes_to_widget() {
        let mut tree = focus_tree(&["main"]);
        assert!(tree.open_popup(
            Box::new(Node::new("popup", Vec::new()).wants_tab_on()),
            Rect::new(20.0, 20.0, 120.0, 80.0),
        ));
        tree.layout(Size::new(320.0, 200.0), &Metrics);

        assert_eq!(tree.focus(), Some("popup"));
        assert_eq!(tree.tab_route(false, false, 0), TabRoute::Widget);
    }

    #[test]
    fn keyrepeat_tab_dispatch_moves_focus() {
        let mut tree = focus_tree(&["first", "last"]);
        focus_id(&mut tree, "first");

        tree.dispatch(&tab_event(true, false, false));
        assert_eq!(tree.focus(), Some("last"));

        tree.dispatch(&tab_event(true, true, false));
        assert_eq!(tree.focus(), Some("first"));
    }

    #[test]
    fn keyrepeat_tab_dispatch_moves_focus_inside_modal() {
        let mut tree = focus_tree(&["main"]);
        assert!(tree.open_modal_popup(
            Box::new(
                Node::new(
                    "modal",
                    vec![
                        Box::new(Node::new("modal-a", Vec::new())),
                        Box::new(Node::new("modal-b", Vec::new())),
                    ],
                )
                .not_focusable(),
            ),
            Rect::new(20.0, 20.0, 200.0, 120.0),
        ));
        tree.layout(Size::new(320.0, 200.0), &Metrics);

        assert_eq!(tree.focus(), Some("modal-a"));
        tree.dispatch(&tab_event(true, false, false));
        assert_eq!(tree.focus(), Some("modal-b"));
    }

    #[test]
    fn tab_route_projects_pending_steps_without_wrapping() {
        let mut tree = focus_tree(&["first", "middle", "last"]);
        focus_id(&mut tree, "root");
        assert_eq!(tree.tab_route(false, false, 0), TabRoute::Traverse);
        assert_eq!(tree.tab_route(false, false, 1), TabRoute::Traverse);
        assert_eq!(tree.tab_route(false, false, 2), TabRoute::Traverse);
        assert_eq!(tree.tab_route(false, false, 3), TabRoute::Leave);

        focus_id(&mut tree, "last");
        assert_eq!(tree.tab_route(false, false, 0), TabRoute::Leave);
        assert_eq!(tree.tab_route(true, false, 0), TabRoute::Traverse);
        assert_eq!(tree.tab_route(true, false, -1), TabRoute::Traverse);
        assert_eq!(tree.tab_route(true, false, -2), TabRoute::Traverse);
        assert_eq!(tree.tab_route(true, false, -3), TabRoute::Leave);

        // 同帧第二次 Tab：第一次投影后已在末项，第二次不得回绕到首项。
        let mut two = focus_tree(&["first", "last"]);
        focus_id(&mut two, "first");
        assert_eq!(two.tab_route(false, false, 0), TabRoute::Traverse);
        assert_eq!(two.tab_route(false, false, 1), TabRoute::Leave);
    }

    #[test]
    fn tab_wrap_false_stops_at_edges_and_true_wraps() {
        let mut tree = focus_tree(&["first", "last"]);
        tree.set_tab_wrap(false);

        focus_id(&mut tree, "root");
        assert!(!tree.focus_prev());
        assert_eq!(tree.focus(), Some("root"));

        focus_id(&mut tree, "last");
        assert!(!tree.focus_next(1));
        assert_eq!(tree.focus(), Some("last"));

        tree.set_tab_wrap(true);
        assert!(tree.focus_next(1));
        assert_eq!(tree.focus(), Some("root"));
    }

    #[test]
    fn stale_modal_root_is_not_a_keyboard_trap() {
        let mut tree = focus_tree(&["first", "last"]);
        focus_id(&mut tree, "last");

        tree.modal_root = Some(vec![0]);
        assert_eq!(tree.tab_route(false, false, 0), TabRoute::Leave);

        let first = tree.node_as_mut::<Node>("first").expect("first node");
        first.modal = true;
        first.open = false;
        tree.modal_root = Some(vec![0]);
        assert!(tree.modal_scope().is_none());
        assert_eq!(tree.tab_route(false, false, 0), TabRoute::Leave);
    }
}

#[cfg(test)]
mod shortcut_dispatch_tests {
    use super::*;
    use crate::json::Json;
    use crate::shortcut::Shortcut;
    use crate::{Command, Constraints, Key, Modifiers};
    use std::cell::Cell;
    use std::rc::Rc;

    struct Metrics;

    impl TextMetrics for Metrics {
        fn measure_text(&self, text: &str, _style: &crate::TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn line_height(&self, _style: &crate::TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    struct KeyProbe {
        saw_enter: Rc<Cell<bool>>,
    }

    impl Widget for KeyProbe {
        fn id(&self) -> &str {
            "probe"
        }

        fn focusable(&self) -> bool {
            true
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut crate::layout::LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(120.0, 32.0))
        }

        fn arrange(
            &mut self,
            _rect: Rect,
            _metrics: &dyn TextMetrics,
            _cache: &mut crate::layout::LayoutCache,
        ) {
        }

        fn rect(&self) -> Rect {
            Rect::new(0.0, 0.0, 120.0, 32.0)
        }

        fn event(&mut self, _ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
            if matches!(
                event,
                UiEvent::Key {
                    key: Key::Enter,
                    ..
                }
            ) {
                self.saw_enter.set(true);
                EventResult::Handled
            } else {
                EventResult::Ignored
            }
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn semantics(&self) -> Semantics {
            Semantics::default()
        }
    }

    fn event(key: Key, modifiers: Modifiers) -> UiEvent {
        UiEvent::Key { key, modifiers }
    }

    fn key_repeat(key: Key, modifiers: Modifiers) -> UiEvent {
        UiEvent::KeyRepeat { key, modifiers }
    }

    fn ctrl() -> Modifiers {
        Modifiers {
            ctrl: true,
            ..Modifiers::default()
        }
    }

    fn latest_trace_entry(tree: &UiTree) -> Json {
        let snapshot = tree.debug_snapshot_json();
        let action_trace = snapshot.get("actionTrace").expect("actionTrace");
        let Json::Arr(entries) = action_trace.get("entries").expect("entries") else {
            panic!("actionTrace.entries 必须是数组");
        };
        entries.last().cloned().expect("至少应有一条 trace")
    }

    fn latest_shortcut_trace(tree: &UiTree) -> Json {
        latest_trace_entry(tree)
            .get("shortcut")
            .expect("每条 trace 都必须有 shortcut 字段")
            .clone()
    }

    #[test]
    fn trace_shortcut_records_dispatched_app_without_args() {
        const SECRET: &str = "TRACE_SHORTCUT_ARGS_SECRET_901";
        let args = Json::obj().set("secret", SECRET);
        let command = Command::app("save", args.clone());
        let mut tree = UiTree::new(Box::new(KeyProbe {
            saw_enter: Rc::new(Cell::new(false)),
        }));
        tree.add_shortcut(Shortcut::ctrl(Key::Char('s'), command.clone()));
        tree.layout(Size::new(320.0, 200.0), &Metrics);
        tree.debug_set_trace_enabled(true);

        let result = tree.dispatch(&event(Key::Char('s'), ctrl()));
        assert!(matches!(result, EventResult::Handled));

        let snapshot = tree.debug_snapshot_json();
        assert!(
            !snapshot.dump().contains(SECRET),
            "action trace 与 shortcuts 都不得导出命令参数"
        );
        let Json::Arr(entries) = snapshot
            .get("actionTrace")
            .and_then(|trace| trace.get("entries"))
            .expect("actionTrace.entries")
        else {
            panic!("actionTrace.entries 必须是数组");
        };
        let entry = entries.last().expect("快捷键事件应写入 trace");
        assert_eq!(entry.get("commandCount").and_then(Json::as_f64), Some(1.0));
        let shortcut = entry.get("shortcut").expect("shortcut");
        assert_eq!(shortcut.get("index").and_then(Json::as_f64), Some(0.0));
        assert_eq!(
            shortcut.get("binding").and_then(Json::as_str),
            Some("Ctrl+S")
        );
        assert_eq!(shortcut.get("repeat").and_then(Json::as_bool), Some(false));
        assert_eq!(
            shortcut.get("dispatched").and_then(Json::as_bool),
            Some(true)
        );
        assert_eq!(shortcut.get("suppressedReason"), Some(&Json::Null));
        let trace_command = shortcut.get("command").expect("command identity");
        assert_eq!(
            trace_command.get("kind").and_then(Json::as_str),
            Some("app")
        );
        assert_eq!(
            trace_command.get("name").and_then(Json::as_str),
            Some("save")
        );
        assert!(trace_command.get("args").is_none());
        assert!(
            !shortcut.dump().contains(SECRET),
            "shortcut trace 不得携带命令参数"
        );

        assert_eq!(tree.drain_commands(), vec![command]);
    }

    #[test]
    fn trace_shortcut_reports_key_repeat_suppressed_by_default() {
        let mut tree = UiTree::new(Box::new(KeyProbe {
            saw_enter: Rc::new(Cell::new(false)),
        }));
        tree.add_shortcut(Shortcut::ctrl(
            Key::Char('s'),
            Command::app("save", Json::Null),
        ));
        tree.layout(Size::new(320.0, 200.0), &Metrics);
        tree.debug_set_trace_enabled(true);

        assert!(matches!(
            tree.dispatch(&event(Key::Char('s'), ctrl())),
            EventResult::Handled
        ));
        assert_eq!(tree.drain_commands().len(), 1);

        let result = tree.dispatch(&key_repeat(Key::Char('s'), ctrl()));
        assert!(!result.is_handled());
        assert!(
            tree.drain_commands().is_empty(),
            "repeat=false 不得重复派发"
        );

        let shortcut = latest_shortcut_trace(&tree);
        assert_eq!(shortcut.get("index").and_then(Json::as_f64), Some(0.0));
        assert_eq!(
            shortcut.get("binding").and_then(Json::as_str),
            Some("Ctrl+S")
        );
        assert_eq!(shortcut.get("repeat").and_then(Json::as_bool), Some(false));
        assert_eq!(
            shortcut.get("dispatched").and_then(Json::as_bool),
            Some(false)
        );
        assert_eq!(
            shortcut.get("suppressedReason").and_then(Json::as_str),
            Some("repeatDisabled")
        );
        assert_eq!(
            shortcut
                .get("command")
                .and_then(|command| command.get("name"))
                .and_then(Json::as_str),
            Some("save")
        );
    }

    #[test]
    fn trace_shortcut_reports_repeat_enabled_dispatch() {
        let command = Command::app("increment", Json::Null);
        let mut tree = UiTree::new(Box::new(KeyProbe {
            saw_enter: Rc::new(Cell::new(false)),
        }));
        tree.add_shortcut(Shortcut::ctrl(Key::Char('s'), command.clone()).repeat(true));
        tree.layout(Size::new(320.0, 200.0), &Metrics);
        tree.debug_set_trace_enabled(true);

        let result = tree.dispatch(&key_repeat(Key::Char('s'), ctrl()));
        assert!(matches!(result, EventResult::Handled));
        assert_eq!(tree.drain_commands(), vec![command]);

        let shortcut = latest_shortcut_trace(&tree);
        assert_eq!(shortcut.get("index").and_then(Json::as_f64), Some(0.0));
        assert_eq!(shortcut.get("repeat").and_then(Json::as_bool), Some(true));
        assert_eq!(
            shortcut.get("dispatched").and_then(Json::as_bool),
            Some(true)
        );
        assert_eq!(shortcut.get("suppressedReason"), Some(&Json::Null));
    }

    #[test]
    fn trace_shortcut_key_repeat_skips_earlier_repeat_disabled_binding() {
        let repeat_command = Command::app("repeat-save", Json::Null);
        let mut tree = UiTree::new(Box::new(KeyProbe {
            saw_enter: Rc::new(Cell::new(false)),
        }));
        tree.add_shortcut(Shortcut::ctrl(
            Key::Char('s'),
            Command::app("single-save", Json::Null),
        ));
        tree.add_shortcut(Shortcut::ctrl(Key::Char('S'), repeat_command.clone()).repeat(true));
        tree.layout(Size::new(320.0, 200.0), &Metrics);
        tree.debug_set_trace_enabled(true);

        assert!(matches!(
            tree.dispatch(&key_repeat(Key::Char('s'), ctrl())),
            EventResult::Handled
        ));
        assert_eq!(tree.drain_commands(), vec![repeat_command]);

        let shortcut = latest_shortcut_trace(&tree);
        assert_eq!(shortcut.get("index").and_then(Json::as_f64), Some(1.0));
        assert_eq!(shortcut.get("repeat").and_then(Json::as_bool), Some(true));
        assert_eq!(
            shortcut.get("dispatched").and_then(Json::as_bool),
            Some(true)
        );
        assert_eq!(
            shortcut
                .get("command")
                .and_then(|command| command.get("name"))
                .and_then(Json::as_str),
            Some("repeat-save")
        );
    }

    #[test]
    fn trace_disabled_keeps_shortcut_dispatch_and_collects_nothing() {
        let command = Command::app("save", Json::Null);
        let mut tree = UiTree::new(Box::new(KeyProbe {
            saw_enter: Rc::new(Cell::new(false)),
        }));
        tree.add_shortcut(Shortcut::ctrl(Key::Char('s'), command.clone()));
        tree.layout(Size::new(320.0, 200.0), &Metrics);

        assert!(matches!(
            tree.dispatch(&event(Key::Char('s'), ctrl())),
            EventResult::Handled
        ));
        assert_eq!(tree.drain_commands(), vec![command]);

        assert!(!tree
            .dispatch(&key_repeat(Key::Char('s'), ctrl()))
            .is_handled());
        assert!(tree.drain_commands().is_empty());

        let trace = tree.debug_trace_json();
        assert_eq!(trace.get("enabled").and_then(Json::as_bool), Some(false));
        let Json::Arr(entries) = trace.get("entries").expect("entries") else {
            panic!("entries 必须是数组");
        };
        assert!(entries.is_empty());
    }

    #[test]
    fn trace_shortcut_is_null_when_control_consumes_event() {
        let saw_enter = Rc::new(Cell::new(false));
        let mut tree = UiTree::new(Box::new(KeyProbe {
            saw_enter: Rc::clone(&saw_enter),
        }));
        tree.add_shortcut(Shortcut::plain(
            Key::Enter,
            Command::app("fallback", Json::Null),
        ));
        tree.layout(Size::new(320.0, 200.0), &Metrics);
        assert!(tree.set_focus(Some("probe".to_string())).is_ok());
        tree.debug_set_trace_enabled(true);

        assert!(matches!(
            tree.dispatch(&event(Key::Enter, Modifiers::default())),
            EventResult::Handled
        ));
        assert!(saw_enter.get());
        assert!(tree.drain_commands().is_empty());
        assert_eq!(latest_shortcut_trace(&tree), Json::Null);
    }

    #[test]
    fn unconsumed_key_triggers_registered_shortcut() {
        let mut tree = UiTree::new(Box::new(KeyProbe {
            saw_enter: Rc::new(Cell::new(false)),
        }));
        let command = || Command::app("save", Json::Null);
        tree.add_shortcut(Shortcut::ctrl(Key::Char('s'), command()));
        tree.layout(Size::new(320.0, 200.0), &Metrics);

        let result = tree.dispatch(&event(
            Key::Char('s'),
            Modifiers {
                ctrl: true,
                ..Modifiers::default()
            },
        ));
        assert!(matches!(result, EventResult::Handled));
        assert_eq!(tree.drain_commands(), vec![command()]);
    }

    #[test]
    fn focused_control_consumes_before_shortcut() {
        let saw_enter = Rc::new(Cell::new(false));
        let mut tree = UiTree::new(Box::new(KeyProbe {
            saw_enter: Rc::clone(&saw_enter),
        }));
        tree.add_shortcut(Shortcut::plain(
            Key::Enter,
            Command::app("fallback", Json::Null),
        ));
        tree.layout(Size::new(320.0, 200.0), &Metrics);
        assert!(tree.set_focus(Some("probe".to_string())).is_ok());

        let result = tree.dispatch(&event(Key::Enter, Modifiers::default()));
        assert!(matches!(result, EventResult::Handled));
        assert!(saw_enter.get());
        assert!(tree.drain_commands().is_empty());
    }

    #[test]
    fn shortcut_conflicts_report_indices_without_changing_dispatch_order() {
        let mut tree = UiTree::new(Box::new(KeyProbe {
            saw_enter: Rc::new(Cell::new(false)),
        }));
        tree.add_shortcut(Shortcut::ctrl(
            Key::Char('s'),
            Command::app("save", Json::Null),
        ));
        tree.add_shortcut(Shortcut::ctrl(
            Key::Char('S'),
            Command::app("save-as", Json::Null),
        ));
        tree.add_shortcut(Shortcut::ctrl_shift(
            Key::Char('s'),
            Command::app("save-all", Json::Null),
        ));

        let conflicts = tree.shortcut_conflicts();
        assert_eq!(conflicts.len(), 1);
        assert_eq!((conflicts[0].first, conflicts[0].second), (0, 1));
        assert_eq!(conflicts[0].key, Key::Char('s'));
        assert_eq!(
            conflicts[0].modifiers,
            Modifiers {
                ctrl: true,
                ..Modifiers::default()
            }
        );

        tree.layout(Size::new(320.0, 200.0), &Metrics);
        let result = tree.dispatch(&event(
            Key::Char('s'),
            Modifiers {
                ctrl: true,
                ..Modifiers::default()
            },
        ));
        assert!(matches!(result, EventResult::Handled));
        assert_eq!(
            tree.drain_commands(),
            vec![Command::app("save", Json::Null)]
        );
    }

    #[test]
    fn debug_snapshot_exposes_shortcuts_without_command_args() {
        const SECRET: &str = "SHORTCUT_ARGS_SECRET_901";
        let mut tree = UiTree::new(Box::new(KeyProbe {
            saw_enter: Rc::new(Cell::new(false)),
        }));
        tree.add_shortcut(Shortcut::ctrl(
            Key::Char('s'),
            Command::app("save", Json::obj().set("secret", SECRET)),
        ));
        tree.add_shortcut(
            Shortcut::ctrl(
                Key::Char('S'),
                Command::node("editor", "commit", Json::obj().set("secret", SECRET)),
            )
            .repeat(true),
        );

        let snapshot = tree.debug_snapshot_json();
        assert!(
            !snapshot.dump().contains(SECRET),
            "调试快照不得导出快捷键命令参数"
        );
        let Json::Arr(shortcuts) = snapshot.get("shortcuts").expect("shortcuts") else {
            panic!("shortcuts 必须是数组");
        };
        assert_eq!(shortcuts.len(), 2);
        assert_eq!(
            shortcuts[0].get("binding").and_then(Json::as_str),
            Some("Ctrl+S")
        );
        assert_eq!(
            shortcuts[0].get("modifiers").and_then(Json::as_str),
            Some("ctrl")
        );
        assert_eq!(
            shortcuts[0].get("repeat").and_then(Json::as_bool),
            Some(false)
        );
        let app_command = shortcuts[0].get("command").expect("app command");
        assert_eq!(app_command.get("kind").and_then(Json::as_str), Some("app"));
        assert_eq!(app_command.get("name").and_then(Json::as_str), Some("save"));
        assert!(app_command.get("args").is_none());

        assert_eq!(
            shortcuts[1].get("repeat").and_then(Json::as_bool),
            Some(true)
        );
        let node_command = shortcuts[1].get("command").expect("node command");
        assert_eq!(
            node_command.get("kind").and_then(Json::as_str),
            Some("node")
        );
        assert_eq!(
            node_command.get("target").and_then(Json::as_str),
            Some("editor")
        );
        assert_eq!(
            node_command.get("action").and_then(Json::as_str),
            Some("commit")
        );
        assert!(node_command.get("args").is_none());

        let Json::Arr(conflicts) = snapshot.get("shortcutConflicts").expect("conflicts") else {
            panic!("shortcutConflicts 必须是数组");
        };
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].get("first").and_then(Json::as_f64), Some(0.0));
        assert_eq!(conflicts[0].get("second").and_then(Json::as_f64), Some(1.0));
        assert_eq!(
            conflicts[0].get("firstBinding").and_then(Json::as_str),
            Some("Ctrl+S")
        );
        assert_eq!(
            conflicts[0].get("secondBinding").and_then(Json::as_str),
            Some("Ctrl+S")
        );
        assert_eq!(
            conflicts[0].get("binding").and_then(Json::as_str),
            Some("Ctrl+S")
        );
        assert_eq!(conflicts[0].get("key").and_then(Json::as_str), Some("s"));
        assert_eq!(
            conflicts[0].get("modifiers").and_then(Json::as_str),
            Some("ctrl")
        );
        assert_eq!(
            snapshot.get("schemaVersion").and_then(Json::as_f64),
            Some(1.0)
        );

        let shortcuts_before = tree.shortcuts().to_vec();
        assert_eq!(tree.debug_snapshot_json().dump(), snapshot.dump());
        assert_eq!(tree.shortcuts(), shortcuts_before.as_slice());
    }

    #[test]
    fn debug_snapshot_shortcuts_are_empty_and_stable_for_new_tree() {
        let tree = UiTree::new(Box::new(KeyProbe {
            saw_enter: Rc::new(Cell::new(false)),
        }));

        let first = tree.debug_snapshot_json();
        let second = tree.debug_snapshot_json();
        assert_eq!(first.dump(), second.dump(), "重复调用必须产生稳定快照");
        assert_eq!(first.get("schemaVersion").and_then(Json::as_f64), Some(1.0));

        let Json::Arr(shortcuts) = first.get("shortcuts").expect("shortcuts") else {
            panic!("shortcuts 必须是数组");
        };
        assert!(shortcuts.is_empty());
        let Json::Arr(conflicts) = first.get("shortcutConflicts").expect("shortcutConflicts")
        else {
            panic!("shortcutConflicts 必须是数组");
        };
        assert!(conflicts.is_empty());
    }

    #[test]
    fn debug_snapshot_orders_multi_modifiers_without_false_conflicts() {
        let mut tree = UiTree::new(Box::new(KeyProbe {
            saw_enter: Rc::new(Cell::new(false)),
        }));
        tree.add_shortcut(Shortcut::new(
            Key::Char('p'),
            Modifiers {
                ctrl: true,
                shift: true,
                alt: true,
            },
            Command::app("palette", Json::Null),
        ));
        tree.add_shortcut(Shortcut::ctrl_shift(
            Key::Char('p'),
            Command::app("print", Json::Null),
        ));

        let snapshot = tree.debug_snapshot_json();
        let Json::Arr(shortcuts) = snapshot.get("shortcuts").expect("shortcuts") else {
            panic!("shortcuts 必须是数组");
        };
        assert_eq!(shortcuts.len(), 2);
        assert_eq!(
            shortcuts[0].get("binding").and_then(Json::as_str),
            Some("Ctrl+Shift+Alt+P")
        );
        assert_eq!(
            shortcuts[0].get("modifiers").and_then(Json::as_str),
            Some("ctrl+shift+alt")
        );
        assert_eq!(
            shortcuts[1].get("binding").and_then(Json::as_str),
            Some("Ctrl+Shift+P")
        );
        assert_eq!(
            shortcuts[1].get("modifiers").and_then(Json::as_str),
            Some("ctrl+shift")
        );

        let Json::Arr(conflicts) = snapshot
            .get("shortcutConflicts")
            .expect("shortcutConflicts")
        else {
            panic!("shortcutConflicts 必须是数组");
        };
        assert!(conflicts.is_empty(), "修饰键不同的绑定不能被报告为冲突");
    }
}

#[cfg(test)]
mod focus_reconcile_tests {
    use super::*;
    use crate::layout::LayoutCache;
    use std::cell::Cell;
    use std::rc::Rc;

    struct Mono;

    impl TextMetrics for Mono {
        fn measure_text(&self, text: &str, _style: &crate::TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn line_height(&self, _style: &crate::TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    struct FocusLeaf {
        id: &'static str,
        rect: Rect,
        focused: Rc<Cell<bool>>,
    }

    impl Widget for FocusLeaf {
        fn id(&self) -> &str {
            self.id
        }

        fn focusable(&self) -> bool {
            true
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: crate::Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(40.0, 20.0))
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn event(&mut self, _ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
            if let UiEvent::Focus(focused) = event {
                self.focused.set(*focused);
                EventResult::Redraw
            } else {
                EventResult::Ignored
            }
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    struct Host {
        rect: Rect,
        children: Vec<Box<dyn Widget>>,
    }

    impl Widget for Host {
        fn id(&self) -> &str {
            "host"
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: crate::Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(200.0, 100.0))
        }

        fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
            self.rect = rect;
            let mut y = rect.y;
            for child in &mut self.children {
                let size = child.measure(metrics, constraints_from(rect), cache);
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

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    fn constraints_from(rect: Rect) -> crate::Constraints {
        crate::Constraints::loose(rect.size())
    }

    fn relayout(tree: &mut UiTree) {
        tree.mark_layout_dirty("host");
        tree.request_layout();
        tree.invalidate_all();
        tree.layout(Size::new(200.0, 100.0), &Mono);
    }

    fn snapshot_has_focused(node: &NodeInfo) -> bool {
        node.focused || node.semantics.focused || node.children.iter().any(snapshot_has_focused)
    }

    #[test]
    fn detached_focus_is_cleared_then_blurred_when_target_returns() {
        let focused = Rc::new(Cell::new(false));
        let mut tree = UiTree::new(Box::new(Host {
            rect: Rect::ZERO,
            children: vec![Box::new(FocusLeaf {
                id: "leaf",
                rect: Rect::ZERO,
                focused: Rc::clone(&focused),
            })],
        }));
        tree.layout(Size::new(200.0, 100.0), &Mono);
        assert!(tree.set_focus(Some("leaf".to_string())).is_ok());
        assert!(focused.get());

        let leaf = tree
            .root_mut()
            .children_mut()
            .expect("host children")
            .pop()
            .expect("leaf");
        relayout(&mut tree);

        assert_eq!(tree.focus(), None);
        assert!(tree.focus_path.is_none(), "悬空焦点路径必须同步清空");
        assert!(!snapshot_has_focused(&tree.snapshot()));
        assert_eq!(
            tree.pending_focus_blurs,
            vec![("leaf".to_string(), tree.generations["leaf"])],
            "分离子树应保留一次待补发的失焦"
        );

        tree.root_mut()
            .children_mut()
            .expect("host children")
            .push(leaf);
        relayout(&mut tree);

        assert!(!focused.get(), "重新挂回后必须补发 Focus(false)");
        assert!(tree.pending_focus_blurs.is_empty());
        assert!(tree.set_focus(Some("leaf".to_string())).is_ok());
        assert!(focused.get(), "清理镜像后重新聚焦必须正常");
    }

    #[test]
    fn popup_focus_survives_structure_reconcile_on_skipped_layout() {
        let focused = Rc::new(Cell::new(false));
        let mut tree = UiTree::new(Box::new(Host {
            rect: Rect::ZERO,
            children: Vec::new(),
        }));
        tree.layout(Size::new(200.0, 100.0), &Mono);

        assert!(tree.open_popup(
            Box::new(FocusLeaf {
                id: "popup.leaf",
                rect: Rect::ZERO,
                focused: Rc::clone(&focused),
            }),
            Rect::new(10.0, 10.0, 80.0, 40.0),
        ));
        tree.layout(Size::new(200.0, 100.0), &Mono);
        tree.layout(Size::new(200.0, 100.0), &Mono);

        assert!(tree.layout_stats().skipped, "主树约束未变，布局应被跳过");
        assert_eq!(
            tree.focus(),
            Some("popup.leaf"),
            "浮层焦点不能被主树结构校正误清"
        );
        assert!(focused.get());
        assert!(snapshot_has_focused(&tree.snapshot()));
    }
}

#[cfg(test)]
mod root_state_tests {
    use super::*;
    use crate::command::Command;
    use crate::json::Json;
    use crate::layout::LayoutCache;
    use crate::widget::Constraints;
    use std::cell::Cell;
    use std::rc::Rc;

    struct Metrics;

    impl TextMetrics for Metrics {
        fn measure_text(&self, text: &str, _style: &crate::TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn line_height(&self, _style: &crate::TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    struct FocusCommandWidget {
        id: &'static str,
        rect: Rect,
        focused: Rc<Cell<bool>>,
        focus_command: Option<Command>,
        blur_command: Option<Command>,
    }

    impl Widget for FocusCommandWidget {
        fn id(&self) -> &str {
            self.id
        }

        fn focusable(&self) -> bool {
            true
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(80.0, 20.0))
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
            let UiEvent::Focus(focused) = event else {
                return EventResult::Ignored;
            };
            self.focused.set(*focused);
            let command = if *focused {
                self.focus_command.clone()
            } else {
                self.blur_command.clone()
            };
            if let Some(command) = command {
                ctx.emit_command(command);
            }
            EventResult::Redraw
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    struct ActionCounter {
        id: &'static str,
        rect: Rect,
        actions: Rc<Cell<usize>>,
    }

    impl Widget for ActionCounter {
        fn id(&self) -> &str {
            self.id
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(80.0, 20.0))
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn event(&mut self, _ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
            if matches!(event, UiEvent::Action { .. }) {
                self.actions.set(self.actions.get() + 1);
                EventResult::Handled
            } else {
                EventResult::Ignored
            }
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    struct StateProbe {
        id: String,
        value: i32,
        focusable: bool,
        focused: bool,
        rect: Rect,
    }

    impl StateProbe {
        fn new(id: &str, value: i32, focusable: bool) -> Self {
            Self {
                id: id.to_string(),
                value,
                focusable,
                focused: false,
                rect: Rect::ZERO,
            }
        }
    }

    impl Widget for StateProbe {
        fn id(&self) -> &str {
            &self.id
        }

        fn focusable(&self) -> bool {
            self.focusable
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(80.0, 20.0))
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
            Some(self)
        }

        fn event(&mut self, _ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
            if let UiEvent::Focus(focused) = event {
                self.focused = *focused;
            }
            EventResult::Ignored
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn semantics(&self) -> Semantics {
            Semantics::default()
        }

        fn save_state(&self) -> Option<Box<dyn std::any::Any>> {
            Some(Box::new(self.value))
        }

        fn restore_state(&mut self, state: Box<dyn std::any::Any>) {
            if let Ok(value) = state.downcast::<i32>() {
                self.value = *value;
            }
        }
    }

    struct StateGroup {
        id: String,
        kids: Vec<Box<dyn Widget>>,
        rect: Rect,
    }

    impl StateGroup {
        fn new(id: &str, kids: Vec<Box<dyn Widget>>) -> Self {
            Self {
                id: id.to_string(),
                kids,
                rect: Rect::ZERO,
            }
        }
    }

    impl Widget for StateGroup {
        fn id(&self) -> &str {
            &self.id
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(160.0, 40.0))
        }

        fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
            self.rect = rect;
            for child in &mut self.kids {
                child.arrange(rect, metrics, cache);
            }
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn children(&self) -> &[Box<dyn Widget>] {
            &self.kids
        }

        fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
            Some(&mut self.kids)
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    fn tree_with_probe(value: i32) -> UiTree {
        UiTree::new(Box::new(StateGroup::new(
            "root",
            vec![Box::new(StateProbe::new("field", value, true))],
        )))
    }

    fn host(children: Vec<Box<dyn Widget>>) -> StateGroup {
        StateGroup::new("host", children)
    }

    fn probe<'a>(tree: &'a mut UiTree, id: &str) -> &'a mut StateProbe {
        tree.find_mut(id)
            .and_then(|node| node.as_any_mut())
            .and_then(|node| node.downcast_mut::<StateProbe>())
            .expect("StateProbe")
    }

    #[test]
    fn replace_root_discards_old_focus_blur_command() {
        let old_command = Command::app("commit", Json::Null);
        let focused = Rc::new(Cell::new(false));
        let mut tree = UiTree::new(Box::new(host(vec![Box::new(FocusCommandWidget {
            id: "field",
            rect: Rect::ZERO,
            focused: Rc::clone(&focused),
            focus_command: None,
            blur_command: Some(old_command.clone()),
        })])));
        assert!(tree.set_focus(Some("field".to_string())).is_ok());
        assert!(focused.get());

        assert!(
            !tree.replace_root(Box::new(host(Vec::new()))),
            "新树没有 field，不能恢复旧焦点"
        );
        assert!(!focused.get(), "旧控件必须收到 synthetic Focus(false)");
        assert!(tree.pending.is_empty(), "替换根时必须清理旧代命令");

        let drained = tree.drain_commands();
        assert!(
            !drained.contains(&old_command),
            "旧树 synthetic blur 命令不能泄漏到新树: {drained:?}"
        );
        assert!(drained.is_empty());
    }

    #[test]
    fn drain_commands_filters_stale_generations_including_node_cascades() {
        let actions = Rc::new(Cell::new(0));
        let mut tree = UiTree::new(Box::new(host(vec![Box::new(ActionCounter {
            id: "action-target",
            rect: Rect::ZERO,
            actions: Rc::clone(&actions),
        })])));
        let current = Command::app("current", Json::Null);
        let current_generation = tree.command_generation;

        tree.pending.push(PendingCommand::untracked(
            current.clone(),
            current_generation,
        ));
        tree.pending.push(PendingCommand::untracked(
            Command::node("action-target", "hit", Json::Null),
            current_generation.wrapping_add(1),
        ));

        assert_eq!(tree.drain_commands(), vec![current]);
        assert_eq!(actions.get(), 0, "旧代 Node 命令不得触发级联");

        tree.pending.push(PendingCommand::untracked(
            Command::node("action-target", "hit", Json::Null),
            current_generation,
        ));
        assert!(tree.drain_commands().is_empty());
        assert_eq!(actions.get(), 1, "当前代 Node 命令仍应正常级联");
    }

    #[test]
    fn replace_root_keeps_commands_emitted_by_new_focus() {
        let old_blur = Command::app("old-blur", Json::Null);
        let new_focus = Command::app("new-focus", Json::Null);
        let old_focused = Rc::new(Cell::new(false));
        let new_focused = Rc::new(Cell::new(false));
        let mut tree = UiTree::new(Box::new(host(vec![Box::new(FocusCommandWidget {
            id: "field",
            rect: Rect::ZERO,
            focused: Rc::clone(&old_focused),
            focus_command: None,
            blur_command: Some(old_blur),
        })])));
        assert!(tree.set_focus(Some("field".to_string())).is_ok());

        assert!(
            tree.replace_root(Box::new(host(vec![Box::new(FocusCommandWidget {
                id: "field",
                rect: Rect::ZERO,
                focused: Rc::clone(&new_focused),
                focus_command: Some(new_focus.clone()),
                blur_command: None,
            })])))
        );
        assert!(!old_focused.get());
        assert!(new_focused.get());
        assert_eq!(
            tree.drain_commands(),
            vec![new_focus],
            "旧代命令作废，但新焦点产生的命令必须保留"
        );
    }

    #[test]
    fn state_roundtrip_restores_state_by_id() {
        let old = tree_with_probe(7);
        let states = old.save_widget_states();
        assert_eq!(states.len(), 1, "只有声明 save_state 的控件才应入表");
        assert!(states.contains_key("field"));

        let mut new = tree_with_probe(0);
        new.restore_widget_states(states);
        assert_eq!(probe(&mut new, "field").value, 7);
        assert!(new.take_layout_request(), "恢复状态后应请求重新布局");
    }

    #[test]
    fn replace_root_preserves_focus_when_id_is_still_focusable() {
        let mut tree = tree_with_probe(1);
        tree.layout(Size::new(200.0, 100.0), &Metrics);
        tree.set_focus(Some("field".to_string()))
            .expect("initial focus");

        assert!(tree.replace_root(Box::new(StateGroup::new(
            "root",
            vec![Box::new(StateProbe::new("field", 2, true))],
        ))));
        assert_eq!(tree.focus(), Some("field"));
        assert!(tree.focus_path.is_some(), "焦点路径必须指向新树节点");
        assert!(
            probe(&mut tree, "field").focused,
            "新控件应收到 Focus(true)"
        );
        assert!(tree.take_layout_request(), "替换根后应请求重新布局");
        assert!(tree.dirty().is_full(), "替换根后应整窗重绘");
    }

    #[test]
    fn restore_widget_states_ignores_missing_ids_and_wrong_types() {
        let mut tree = tree_with_probe(5);
        let mut states = WidgetStateMap::new();
        states.insert("missing".to_string(), Box::new(99i32));
        states.insert("field".to_string(), Box::new("not an i32".to_string()));

        tree.restore_widget_states(states);

        assert_eq!(
            probe(&mut tree, "field").value,
            5,
            "类型不匹配的状态不得改动控件"
        );
    }

    #[test]
    fn signal_invalidation_requests_layout_and_wakes_on_transition() {
        let mut tree = tree_with_probe(1);
        tree.layout(Size::new(200.0, 100.0), &Metrics);
        let _ = tree.take_layout_request();

        let wakes = Rc::new(Cell::new(0));
        let wakes_hook = Rc::clone(&wakes);
        tree.set_wake_hook(Some(Rc::new(move || {
            wakes_hook.set(wakes_hook.get() + 1);
        })));

        let queue = tree.invalidation();
        let signal = crate::signal::Signal::new(1i32);
        signal.subscribe("field", queue);
        assert!(signal.set(2));
        assert_eq!(wakes.get(), 1, "队列由空变非空时应唤醒宿主");
        assert!(tree.take_layout_request(), "Signal 变化必须请求重排");
        assert!(!tree.take_layout_request(), "请求只消费一次");

        // `take_layout_request` 已经 drain 过失效队列；再次变化应重新唤醒。
        assert!(signal.set(3));
        assert_eq!(wakes.get(), 2);
        assert!(tree.take_layout_request());

        // 直接调用 layout() 会消费自身 drain 出的请求，不能泄漏到下一帧。
        assert!(signal.set(4));
        tree.layout(Size::new(200.0, 100.0), &Metrics);
        assert!(!tree.take_layout_request());
    }
}

#[cfg(test)]
mod pointer_capture_tests {
    use super::*;
    use crate::event::{EventResult, Modifiers, ScrollDelta, ScrollSource, UiEvent};
    use crate::layout::LayoutCache;
    use crate::Constraints;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    struct Mono;

    impl TextMetrics for Mono {
        fn measure_text(&self, text: &str, _style: &crate::TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn line_height(&self, _style: &crate::TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    #[derive(Clone, Debug, PartialEq)]
    struct Observed {
        phase: EventPhase,
        event: UiEvent,
        pointer_id: Option<PointerId>,
        pointer_kind: PointerKind,
        focus_visible: bool,
        focus_source: Option<FocusSource>,
        default_prevented: bool,
    }

    struct ProbeSpec {
        id: &'static str,
        rect: Rect,
        pointer_aware: bool,
        focusable: bool,
        request_focus: bool,
        grab: bool,
        release_on_move: bool,
        prevent_default: bool,
    }

    impl ProbeSpec {
        fn new(id: &'static str, rect: Rect) -> Self {
            Self {
                id,
                rect,
                pointer_aware: false,
                focusable: false,
                request_focus: false,
                grab: false,
                release_on_move: false,
                prevent_default: false,
            }
        }

        fn pointer_aware(mut self) -> Self {
            self.pointer_aware = true;
            self
        }

        fn focusable(mut self) -> Self {
            self.focusable = true;
            self
        }

        fn request_focus(mut self) -> Self {
            self.request_focus = true;
            self
        }

        fn grab(mut self) -> Self {
            self.grab = true;
            self
        }

        fn release_on_move(mut self) -> Self {
            self.release_on_move = true;
            self
        }

        fn prevent_default(mut self) -> Self {
            self.prevent_default = true;
            self
        }
    }

    struct ProbeNode {
        id: &'static str,
        rect: Rect,
        pointer_aware: bool,
        focusable: bool,
        request_focus: bool,
        grab: bool,
        release_on_move: bool,
        prevent_default: bool,
        disabled: Rc<Cell<bool>>,
        log: Rc<RefCell<Vec<Observed>>>,
        lost: Rc<Cell<u32>>,
    }

    impl Widget for ProbeNode {
        fn id(&self) -> &str {
            self.id
        }

        fn focusable(&self) -> bool {
            self.focusable
        }

        fn is_disabled(&self) -> bool {
            self.disabled.get()
        }

        fn accepts_pointer_events(&self) -> bool {
            self.pointer_aware
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(self.rect.w, self.rect.h))
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            if rect.w > 0.0 && rect.h > 0.0 {
                self.rect = rect;
            }
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
            self.log.borrow_mut().push(Observed {
                phase: ctx.phase,
                event: event.clone(),
                pointer_id: ctx.pointer_id(),
                pointer_kind: ctx.pointer_kind(),
                focus_visible: ctx.is_focus_visible(),
                focus_source: ctx.focus_source(),
                default_prevented: ctx.is_default_prevented(),
            });
            if self.disabled.get() {
                return EventResult::Ignored;
            }
            let target = ctx.is_target();
            match event {
                UiEvent::MouseDown { pos, .. } | UiEvent::PointerDown { pos, .. }
                    if target && self.rect.contains(*pos) =>
                {
                    if self.prevent_default {
                        ctx.prevent_default();
                    }
                    if self.request_focus {
                        ctx.request_focus(self.id.to_string());
                    }
                    if self.grab {
                        ctx.set_pointer_capture(self.id.to_string());
                    }
                    EventResult::Handled
                }
                UiEvent::MouseMove { .. } | UiEvent::PointerMove { .. } if target => {
                    if self.release_on_move {
                        ctx.release_pointer_capture();
                    }
                    EventResult::Handled
                }
                UiEvent::MouseUp { .. }
                | UiEvent::PointerUp { .. }
                | UiEvent::PointerCancel { .. }
                    if target =>
                {
                    EventResult::Handled
                }
                _ => EventResult::Ignored,
            }
        }

        fn pointer_capture_lost(&mut self) {
            self.lost.set(self.lost.get() + 1);
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    struct ProbeHandle {
        log: Rc<RefCell<Vec<Observed>>>,
        lost: Rc<Cell<u32>>,
    }

    fn make_probe(spec: &ProbeSpec) -> (Box<dyn Widget>, ProbeHandle) {
        let log = Rc::new(RefCell::new(Vec::new()));
        let lost = Rc::new(Cell::new(0));
        let disabled = Rc::new(Cell::new(false));
        let handle = ProbeHandle {
            log: Rc::clone(&log),
            lost: Rc::clone(&lost),
        };
        let widget = Box::new(ProbeNode {
            id: spec.id,
            rect: spec.rect,
            pointer_aware: spec.pointer_aware,
            focusable: spec.focusable,
            request_focus: spec.request_focus,
            grab: spec.grab,
            release_on_move: spec.release_on_move,
            prevent_default: spec.prevent_default,
            disabled,
            log,
            lost,
        });
        (widget, handle)
    }

    struct CaptureNode {
        id: &'static str,
        rect: Rect,
        grab_on_down: bool,
        disabled: Rc<Cell<bool>>,
        log: Rc<RefCell<Vec<&'static str>>>,
        lost: Rc<Cell<u32>>,
    }

    impl Widget for CaptureNode {
        fn id(&self) -> &str {
            self.id
        }

        fn is_disabled(&self) -> bool {
            self.disabled.get()
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(self.rect.w, self.rect.h))
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            if rect.w > 0.0 && rect.h > 0.0 {
                self.rect = rect;
            }
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
            match event {
                UiEvent::MouseDown { .. } => {
                    self.log.borrow_mut().push("down");
                    if self.grab_on_down {
                        // 故意不检查 disabled：由树负责拒绝非法捕获。
                        ctx.set_pointer_capture(self.id.to_string());
                    }
                    EventResult::Handled
                }
                UiEvent::MouseUp { .. } => {
                    self.log.borrow_mut().push("up");
                    EventResult::Handled
                }
                UiEvent::MouseMove { .. } => {
                    self.log.borrow_mut().push("move");
                    EventResult::Handled
                }
                UiEvent::Scroll { .. } => {
                    self.log.borrow_mut().push("scroll");
                    EventResult::Handled
                }
                _ => EventResult::Ignored,
            }
        }

        fn pointer_capture_lost(&mut self) {
            self.lost.set(self.lost.get() + 1);
            self.log.borrow_mut().push("lost");
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    struct CaptureStage {
        id: &'static str,
        kids: Vec<Box<dyn Widget>>,
        rects: Vec<(&'static str, Rect)>,
        rect: Rect,
        prevent_default_on_capture: bool,
        disabled: Rc<Cell<bool>>,
        log: Rc<RefCell<Vec<&'static str>>>,
    }

    impl CaptureStage {
        fn new(kids: Vec<Box<dyn Widget>>, rects: Vec<(&'static str, Rect)>) -> Self {
            Self {
                id: "stage",
                kids,
                rects,
                rect: Rect::ZERO,
                prevent_default_on_capture: false,
                disabled: Rc::new(Cell::new(false)),
                log: Rc::new(RefCell::new(Vec::new())),
            }
        }
    }

    impl Widget for CaptureStage {
        fn id(&self) -> &str {
            self.id
        }

        fn accepts_pointer_events(&self) -> bool {
            true
        }

        fn is_disabled(&self) -> bool {
            self.disabled.get()
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(200.0, 120.0))
        }

        fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
            self.rect = rect;
            for kid in &mut self.kids {
                if let Some((_, target)) = self.rects.iter().find(|(id, _)| *id == kid.id()) {
                    kid.arrange(*target, metrics, cache);
                }
            }
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn children(&self) -> &[Box<dyn Widget>] {
            &self.kids
        }

        fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
            Some(&mut self.kids)
        }

        fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
            if self.prevent_default_on_capture
                && ctx.phase == EventPhase::Capture
                && matches!(event, UiEvent::PointerDown { .. })
            {
                ctx.prevent_default();
            }
            match event {
                UiEvent::MouseDown { .. } => self.log.borrow_mut().push("down"),
                UiEvent::Wheel { .. } => self.log.borrow_mut().push("wheel"),
                UiEvent::Scroll { .. } => self.log.borrow_mut().push("scroll"),
                _ => {}
            }
            EventResult::Ignored
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    struct NodeHandle {
        log: Rc<RefCell<Vec<&'static str>>>,
        lost: Rc<Cell<u32>>,
        disabled: Rc<Cell<bool>>,
    }

    fn build_tree(specs: &[(&'static str, Rect, bool, bool)]) -> (UiTree, Vec<NodeHandle>) {
        let (root, handles) = build_stage(specs);
        (UiTree::new(root), handles)
    }

    fn build_stage(
        specs: &[(&'static str, Rect, bool, bool)],
    ) -> (Box<dyn Widget>, Vec<NodeHandle>) {
        let (stage, handles) = build_stage_with_controls(specs);
        (stage, handles)
    }

    fn build_stage_with_controls(
        specs: &[(&'static str, Rect, bool, bool)],
    ) -> (Box<CaptureStage>, Vec<NodeHandle>) {
        let mut handles = Vec::new();
        let mut kids: Vec<Box<dyn Widget>> = Vec::new();
        let mut rects = Vec::new();
        for &(id, rect, grab_on_down, disabled) in specs {
            let log = Rc::new(RefCell::new(Vec::new()));
            let lost = Rc::new(Cell::new(0));
            let disabled = Rc::new(Cell::new(disabled));
            handles.push(NodeHandle {
                log: Rc::clone(&log),
                lost: Rc::clone(&lost),
                disabled: Rc::clone(&disabled),
            });
            kids.push(Box::new(CaptureNode {
                id,
                rect,
                grab_on_down,
                disabled,
                log,
                lost,
            }));
            rects.push((id, rect));
        }
        (Box::new(CaptureStage::new(kids, rects)), handles)
    }

    fn build_probe_tree_with(
        specs: &[ProbeSpec],
        prevent_default_on_capture: bool,
    ) -> (UiTree, Vec<ProbeHandle>) {
        let (stage, handles) = build_probe_stage(specs, prevent_default_on_capture);
        (UiTree::new(stage), handles)
    }

    fn build_probe_stage(
        specs: &[ProbeSpec],
        prevent_default_on_capture: bool,
    ) -> (Box<dyn Widget>, Vec<ProbeHandle>) {
        let mut handles = Vec::new();
        let mut kids: Vec<Box<dyn Widget>> = Vec::new();
        let mut rects = Vec::new();
        for spec in specs {
            let (widget, handle) = make_probe(spec);
            handles.push(handle);
            kids.push(widget);
            rects.push((spec.id, spec.rect));
        }
        let mut stage = CaptureStage::new(kids, rects);
        stage.prevent_default_on_capture = prevent_default_on_capture;
        (Box::new(stage), handles)
    }

    fn build_probe_tree(specs: &[ProbeSpec]) -> (UiTree, Vec<ProbeHandle>) {
        build_probe_tree_with(specs, false)
    }

    fn mouse_down_at(pos: Pos) -> UiEvent {
        UiEvent::MouseDown {
            pos,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
        }
    }

    fn mouse_up_at(pos: Pos) -> UiEvent {
        UiEvent::MouseUp {
            pos,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
        }
    }

    fn pointer_down_at(pointer: PointerId, kind: PointerKind, pos: Pos) -> UiEvent {
        UiEvent::PointerDown {
            pointer,
            kind,
            pos,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
        }
    }

    fn pointer_move_at(pointer: PointerId, kind: PointerKind, pos: Pos) -> UiEvent {
        UiEvent::PointerMove { pointer, kind, pos }
    }

    fn pointer_up_at(pointer: PointerId, kind: PointerKind, pos: Pos) -> UiEvent {
        UiEvent::PointerUp {
            pointer,
            kind,
            pos,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
        }
    }

    fn pointer_cancel_at(pointer: PointerId, kind: PointerKind, pos: Pos) -> UiEvent {
        UiEvent::PointerCancel { pointer, kind, pos }
    }

    fn last_focus_visibility(log: &Rc<RefCell<Vec<Observed>>>, focused: bool) -> Option<bool> {
        log.borrow()
            .iter()
            .rev()
            .find(|observed| matches!(observed.event, UiEvent::Focus(on) if on == focused))
            .map(|observed| observed.focus_visible)
    }

    #[test]
    fn capture_routes_move_and_up_outside_target_until_release() {
        let (mut tree, nodes) = build_tree(&[
            ("grab", Rect::new(0.0, 0.0, 40.0, 40.0), true, false),
            ("other", Rect::new(100.0, 0.0, 60.0, 40.0), false, false),
        ]);
        tree.layout(Size::new(200.0, 120.0), &Mono);

        assert_eq!(
            tree.dispatch(&mouse_down_at(Pos::new(10.0, 10.0))),
            EventResult::Handled
        );
        assert_eq!(
            tree.primary_capture().map(|cap| cap.target.as_str()),
            Some("grab")
        );

        assert_eq!(
            tree.dispatch(&UiEvent::MouseMove {
                pos: Pos::new(120.0, 10.0)
            }),
            EventResult::Handled
        );
        assert_eq!(
            tree.dispatch(&mouse_up_at(Pos::new(120.0, 10.0))),
            EventResult::Handled
        );
        assert!(tree.primary_capture().is_none(), "MouseUp 必须自动释放捕获");
        assert!(tree.pointer_button.is_none());

        assert_eq!(
            tree.dispatch(&UiEvent::MouseMove {
                pos: Pos::new(120.0, 10.0)
            }),
            EventResult::Handled
        );

        assert_eq!(
            *nodes[0].log.borrow(),
            vec!["down", "move", "up"],
            "捕获期间越界的 Move/Up 必须交给捕获者"
        );
        assert_eq!(*nodes[1].log.borrow(), vec!["move"]);
        assert_eq!(nodes[0].lost.get(), 0);
    }

    #[test]
    fn wrong_button_up_keeps_capture_until_matching_release() {
        let (mut tree, nodes) = build_tree(&[
            ("grab", Rect::new(0.0, 0.0, 40.0, 40.0), true, false),
            ("other", Rect::new(100.0, 0.0, 60.0, 40.0), false, false),
        ]);
        tree.layout(Size::new(200.0, 120.0), &Mono);

        assert_eq!(
            tree.dispatch(&mouse_down_at(Pos::new(10.0, 10.0))),
            EventResult::Handled
        );
        assert_eq!(
            tree.primary_capture().map(|cap| cap.target.as_str()),
            Some("grab")
        );
        assert_eq!(
            tree.primary_capture().and_then(|cap| cap.button),
            Some(MouseButton::Left),
            "左键起手必须把按钮写进捕获状态"
        );
        assert_eq!(tree.pointer_button, Some(MouseButton::Left));

        let right_up = UiEvent::MouseUp {
            pos: Pos::new(120.0, 10.0),
            button: MouseButton::Right,
            modifiers: Modifiers::default(),
        };
        assert_eq!(
            tree.dispatch(&right_up),
            EventResult::Handled,
            "捕获期间的不匹配抬起应被吞掉，不能穿透背景"
        );
        assert_eq!(
            tree.primary_capture().map(|cap| cap.target.as_str()),
            Some("grab"),
            "非左键抬起不得释放左键捕获"
        );
        assert_eq!(tree.pointer_button, Some(MouseButton::Left));

        assert_eq!(
            tree.dispatch(&UiEvent::MouseMove {
                pos: Pos::new(120.0, 10.0)
            }),
            EventResult::Handled
        );
        assert_eq!(
            tree.dispatch(&mouse_up_at(Pos::new(120.0, 10.0))),
            EventResult::Handled
        );
        assert!(tree.primary_capture().is_none(), "匹配抬起才释放捕获");
        assert!(tree.pointer_button.is_none());
        assert_eq!(*nodes[0].log.borrow(), vec!["down", "move", "up"]);
        assert!(
            nodes[1].log.borrow().is_empty(),
            "错误按钮抬起及其后的捕获移动都不得落到背景节点"
        );
        assert_eq!(nodes[0].lost.get(), 0);
    }

    #[test]
    fn wrong_button_pointer_up_keeps_pointer_capture() {
        let pointer = PointerId::new(7);
        let (mut tree, nodes) = build_probe_tree(&[
            ProbeSpec::new("grab", Rect::new(0.0, 0.0, 40.0, 40.0))
                .pointer_aware()
                .grab(),
            ProbeSpec::new("other", Rect::new(100.0, 0.0, 60.0, 40.0)),
        ]);
        tree.layout(Size::new(200.0, 120.0), &Mono);

        assert_eq!(
            tree.dispatch(&pointer_down_at(
                pointer,
                PointerKind::Touch,
                Pos::new(10.0, 10.0)
            )),
            EventResult::Handled
        );
        assert_eq!(tree.primary_capture().map(|cap| cap.pointer), Some(pointer));
        assert_eq!(
            tree.primary_capture().and_then(|cap| cap.button),
            Some(MouseButton::Left)
        );

        let wrong_up = UiEvent::PointerUp {
            pointer,
            kind: PointerKind::Touch,
            pos: Pos::new(120.0, 10.0),
            button: MouseButton::Right,
            modifiers: Modifiers::default(),
        };
        assert_eq!(tree.dispatch(&wrong_up), EventResult::Handled);
        assert_eq!(
            tree.primary_capture().map(|cap| cap.pointer),
            Some(pointer),
            "另一按钮的 PointerUp 不得释放 PointerDown 建立的捕获"
        );
        assert_eq!(
            nodes[0]
                .log
                .borrow()
                .iter()
                .filter(|observed| matches!(observed.event, UiEvent::PointerUp { .. }))
                .count(),
            0
        );
        assert_eq!(nodes[1].lost.get(), 0);

        assert_eq!(
            tree.dispatch(&pointer_up_at(
                pointer,
                PointerKind::Touch,
                Pos::new(120.0, 10.0)
            )),
            EventResult::Handled
        );
        assert!(tree.primary_capture().is_none());
        assert_eq!(
            nodes[0]
                .log
                .borrow()
                .iter()
                .filter(|observed| matches!(observed.event, UiEvent::PointerUp { .. }))
                .count(),
            1
        );
        assert_eq!(nodes[0].lost.get(), 0);
    }

    #[test]
    fn capture_rejects_disabled_target() {
        let (mut tree, nodes) = build_tree(&[
            ("grab", Rect::new(0.0, 0.0, 40.0, 40.0), true, true),
            ("other", Rect::new(100.0, 0.0, 60.0, 40.0), false, false),
        ]);
        tree.layout(Size::new(200.0, 120.0), &Mono);

        assert_eq!(
            tree.dispatch(&mouse_down_at(Pos::new(10.0, 10.0))),
            EventResult::Handled
        );
        assert!(
            tree.primary_capture().is_none(),
            "禁用节点不能成为指针捕获目标"
        );
        assert_eq!(nodes[0].lost.get(), 0, "未建立捕获时不得回调 lost");

        assert_eq!(
            tree.dispatch(&UiEvent::MouseMove {
                pos: Pos::new(120.0, 10.0)
            }),
            EventResult::Handled
        );
        assert_eq!(*nodes[1].log.borrow(), vec!["move"]);
        assert!(
            nodes[0].log.borrow().is_empty(),
            "禁用节点不得收到 MouseDown，事件由树级门控吞掉"
        );
    }

    #[test]
    fn disabled_subtree_blocks_interaction_but_preserves_hover() {
        let (stage, nodes) =
            build_stage_with_controls(&[("child", Rect::new(0.0, 0.0, 40.0, 40.0), false, false)]);
        let stage_disabled = Rc::clone(&stage.disabled);
        let stage_log = Rc::clone(&stage.log);
        let mut tree = UiTree::new(stage as Box<dyn Widget>);
        tree.layout(Size::new(200.0, 120.0), &Mono);

        stage_disabled.set(true);
        assert_eq!(
            tree.dispatch(&mouse_down_at(Pos::new(10.0, 10.0))),
            EventResult::Handled,
            "禁用子树吞掉按下，不穿透"
        );
        assert_eq!(
            tree.dispatch(&mouse_up_at(Pos::new(10.0, 40.0))),
            EventResult::Handled
        );
        assert_eq!(
            tree.dispatch(&pointer_down_at(
                PointerId::new(7),
                PointerKind::Touch,
                Pos::new(10.0, 10.0),
            )),
            EventResult::Handled
        );
        assert_eq!(
            tree.dispatch(&UiEvent::Wheel {
                delta: 120.0,
                pos: Pos::new(10.0, 10.0),
                mods: Modifiers::default(),
            }),
            EventResult::Handled,
            "根节点自身禁用时滚轮不得穿透"
        );
        assert_eq!(
            tree.dispatch(&UiEvent::FileDrop {
                paths: Vec::new(),
                files: Vec::new(),
                pos: Pos::new(10.0, 10.0),
            }),
            EventResult::Handled
        );

        // Hover 不在门控内：Tooltip 仍可解释禁用原因。
        tree.dispatch(&UiEvent::MouseMove {
            pos: Pos::new(10.0, 10.0),
        });
        assert_eq!(
            *nodes[0].log.borrow(),
            vec!["move"],
            "禁用子树只接收 hover，不接收交互事件"
        );
        assert!(
            stage_log.borrow().is_empty(),
            "禁用根自身不得接收到按下/滚动"
        );
    }

    #[test]
    fn disabled_child_blocks_pointer_but_wheel_reaches_enabled_ancestor() {
        let (stage, nodes) = build_stage_with_controls(&[
            ("disabled", Rect::new(0.0, 0.0, 40.0, 40.0), false, true),
            ("sibling", Rect::new(100.0, 0.0, 60.0, 40.0), false, false),
        ]);
        let stage_log = Rc::clone(&stage.log);
        let mut tree = UiTree::new(stage);
        tree.layout(Size::new(200.0, 120.0), &Mono);

        assert_eq!(
            tree.dispatch(&mouse_down_at(Pos::new(10.0, 10.0))),
            EventResult::Handled
        );
        assert_eq!(
            tree.dispatch(&mouse_up_at(Pos::new(10.0, 10.0))),
            EventResult::Handled
        );
        assert!(
            nodes[0].log.borrow().is_empty(),
            "禁用子节点不得收到按下/抬起"
        );
        assert!(
            stage_log.borrow().is_empty(),
            "禁用子节点上的按下不得冒泡给祖先"
        );

        assert_eq!(
            tree.dispatch(&UiEvent::Wheel {
                delta: 120.0,
                pos: Pos::new(10.0, 10.0),
                mods: Modifiers::default(),
            }),
            EventResult::Ignored
        );
        assert_eq!(
            tree.dispatch(&UiEvent::Scroll {
                delta: ScrollDelta::vertical(24.0),
                pos: Pos::new(10.0, 10.0),
                source: ScrollSource::Wheel,
            }),
            EventResult::Ignored
        );
        assert_eq!(
            *stage_log.borrow(),
            vec!["wheel", "scroll"],
            "滚轮/精确滚动必须沿滚动链到达已启用祖先"
        );
        assert!(
            nodes[0].log.borrow().is_empty(),
            "禁用子节点自身仍不得接收滚动事件"
        );

        // 同层启用控件不受影响。
        assert_eq!(
            tree.dispatch(&mouse_down_at(Pos::new(120.0, 10.0))),
            EventResult::Handled
        );
        assert_eq!(*nodes[1].log.borrow(), vec!["down"]);
    }

    #[test]
    fn disabled_ancestor_excludes_descendant_from_focus_and_capture() {
        let (stage, nodes) = build_stage_with_controls(&[
            ("grab", Rect::new(0.0, 0.0, 40.0, 40.0), true, false),
            ("other", Rect::new(100.0, 0.0, 60.0, 40.0), false, false),
        ]);
        let stage_disabled = Rc::clone(&stage.disabled);
        let mut tree = UiTree::new(stage);
        tree.layout(Size::new(200.0, 120.0), &Mono);

        assert_eq!(
            tree.dispatch(&mouse_down_at(Pos::new(10.0, 10.0))),
            EventResult::Handled
        );
        assert_eq!(
            tree.primary_capture().map(|cap| cap.target.as_str()),
            Some("grab")
        );

        stage_disabled.set(true);
        assert_eq!(
            tree.dispatch(&UiEvent::MouseMove {
                pos: Pos::new(120.0, 10.0)
            }),
            EventResult::Handled,
            "hover 仍送达已启用后代，用于 Tooltip"
        );
        assert!(tree.primary_capture().is_none());
        assert_eq!(nodes[0].lost.get(), 1, "祖先禁用必须通知捕获丢失");
        assert_eq!(*nodes[0].log.borrow(), vec!["down", "lost"]);
        assert_eq!(*nodes[1].log.borrow(), vec!["move"]);
    }

    #[test]
    fn disabled_ancestor_blocks_focus_for_descendant() {
        let (probe, _handle) = make_probe(&ProbeSpec {
            id: "field",
            rect: Rect::new(0.0, 0.0, 40.0, 40.0),
            pointer_aware: false,
            focusable: true,
            request_focus: false,
            grab: false,
            release_on_move: false,
            prevent_default: false,
        });
        let stage = CaptureStage::new(
            vec![probe],
            vec![("field", Rect::new(0.0, 0.0, 40.0, 40.0))],
        );
        let stage_disabled = Rc::clone(&stage.disabled);
        stage_disabled.set(true);
        let mut tree = UiTree::new(Box::new(stage));
        tree.layout(Size::new(200.0, 120.0), &Mono);

        assert_eq!(tree.focus_order_len(), 0, "禁用祖先的子树不进 Tab 顺序");
        assert_eq!(
            tree.set_focus(Some("field".to_string())),
            Err(FocusError::NotFocusable)
        );
        assert_eq!(tree.focus(), None);

        stage_disabled.set(false);
        tree.mark_layout_dirty("stage");
        tree.request_layout();
        tree.layout(Size::new(200.0, 120.0), &Mono);
        assert_eq!(tree.focus_order_len(), 1);
        assert_eq!(tree.set_focus(Some("field".to_string())), Ok(()));
        assert_eq!(tree.focus(), Some("field"));
    }

    #[test]
    fn capture_is_revoked_when_target_becomes_disabled() {
        let (mut tree, nodes) = build_tree(&[
            ("grab", Rect::new(0.0, 0.0, 40.0, 40.0), true, false),
            ("other", Rect::new(100.0, 0.0, 60.0, 40.0), false, false),
        ]);
        tree.layout(Size::new(200.0, 120.0), &Mono);

        assert_eq!(
            tree.dispatch(&mouse_down_at(Pos::new(10.0, 10.0))),
            EventResult::Handled
        );
        assert!(tree.primary_capture().is_some());

        nodes[0].disabled.set(true);
        assert_eq!(
            tree.dispatch(&UiEvent::MouseMove {
                pos: Pos::new(120.0, 10.0)
            }),
            EventResult::Handled
        );

        assert!(tree.primary_capture().is_none());
        assert_eq!(nodes[0].lost.get(), 1, "禁用化必须通知捕获丢失");
        assert_eq!(
            *nodes[0].log.borrow(),
            vec!["down", "lost"],
            "失效目标不得再收到 Move"
        );
        assert_eq!(*nodes[1].log.borrow(), vec!["move"]);
    }

    #[test]
    fn notify_pointer_capture_lost_ends_gesture_and_clears_hover() {
        let (mut tree, nodes) = build_tree(&[
            ("grab", Rect::new(0.0, 0.0, 40.0, 40.0), true, false),
            ("other", Rect::new(100.0, 0.0, 60.0, 40.0), false, false),
        ]);
        tree.layout(Size::new(200.0, 120.0), &Mono);

        assert_eq!(
            tree.dispatch(&UiEvent::MouseMove {
                pos: Pos::new(10.0, 10.0)
            }),
            EventResult::Handled
        );
        assert_eq!(tree.hovered.as_deref(), Some("grab"));
        assert_eq!(
            tree.dispatch(&mouse_down_at(Pos::new(10.0, 10.0))),
            EventResult::Handled
        );
        assert!(tree.primary_capture().is_some());

        assert!(tree.notify_pointer_capture_lost());
        assert!(tree.primary_capture().is_none());
        assert!(tree.pointer_button.is_none());
        assert!(tree.hovered.is_none());
        assert_eq!(nodes[0].lost.get(), 1);
        assert!(!tree.notify_pointer_capture_lost(), "重复调用必须幂等");
        assert_eq!(nodes[0].lost.get(), 1);

        // 手势结束后普通命中恢复。
        let before = nodes[1].log.borrow().len();
        assert_eq!(
            tree.dispatch(&UiEvent::MouseMove {
                pos: Pos::new(120.0, 10.0)
            }),
            EventResult::Handled
        );
        assert_eq!(nodes[1].log.borrow().len(), before + 1);
    }

    #[test]
    fn removing_capture_target_notifies_lost_and_clears_capture() {
        let (mut tree, nodes) = build_tree(&[
            ("grab", Rect::new(0.0, 0.0, 40.0, 40.0), true, false),
            ("other", Rect::new(100.0, 0.0, 60.0, 40.0), false, false),
        ]);
        tree.layout(Size::new(200.0, 120.0), &Mono);
        assert_eq!(
            tree.dispatch(&mouse_down_at(Pos::new(10.0, 10.0))),
            EventResult::Handled
        );

        assert!(tree.remove_node("grab"));
        assert!(tree.primary_capture().is_none());
        assert_eq!(nodes[0].lost.get(), 1, "卸载前必须通知捕获丢失");
        tree.layout(Size::new(200.0, 120.0), &Mono);

        assert_eq!(
            tree.dispatch(&UiEvent::MouseMove {
                pos: Pos::new(120.0, 10.0)
            }),
            EventResult::Handled
        );
        assert_eq!(*nodes[1].log.borrow(), vec!["move"]);
    }

    #[test]
    fn layout_refresh_keeps_valid_capture_and_revokes_newly_disabled() {
        let (mut tree, nodes) = build_tree(&[
            ("grab", Rect::new(0.0, 0.0, 40.0, 40.0), true, false),
            ("other", Rect::new(100.0, 0.0, 60.0, 40.0), false, false),
        ]);
        tree.layout(Size::new(200.0, 120.0), &Mono);
        assert_eq!(
            tree.dispatch(&mouse_down_at(Pos::new(10.0, 10.0))),
            EventResult::Handled
        );

        tree.layout(Size::new(220.0, 120.0), &Mono);
        assert_eq!(
            tree.primary_capture().map(|cap| cap.target.as_str()),
            Some("grab")
        );
        assert_eq!(nodes[0].lost.get(), 0);

        nodes[0].disabled.set(true);
        tree.layout(Size::new(240.0, 120.0), &Mono);
        assert!(tree.primary_capture().is_none());
        assert_eq!(
            nodes[0].lost.get(),
            1,
            "布局校正发现目标禁用时必须按 lost 清理"
        );
    }

    #[test]
    fn scroll_still_uses_hit_testing_during_pointer_capture() {
        let (mut tree, nodes) = build_tree(&[
            ("grab", Rect::new(0.0, 0.0, 40.0, 40.0), true, false),
            ("other", Rect::new(100.0, 0.0, 60.0, 40.0), false, false),
        ]);
        tree.layout(Size::new(200.0, 120.0), &Mono);
        assert_eq!(
            tree.dispatch(&mouse_down_at(Pos::new(10.0, 10.0))),
            EventResult::Handled
        );

        let scroll = UiEvent::Scroll {
            delta: ScrollDelta::vertical(24.0),
            pos: Pos::new(120.0, 10.0),
            source: ScrollSource::Wheel,
        };
        assert_eq!(tree.dispatch(&scroll), EventResult::Handled);
        assert_eq!(
            *nodes[1].log.borrow(),
            vec!["scroll"],
            "滚轮不是拖拽手势，不应被捕获者劫持"
        );
        assert_eq!(
            *nodes[0].log.borrow(),
            vec!["down"],
            "捕获者只接收指针 Move/Up"
        );
    }

    #[test]
    fn replace_root_migrates_capture_to_matching_new_node() {
        let (mut tree, old_nodes) = build_tree(&[
            ("grab", Rect::new(0.0, 0.0, 40.0, 40.0), true, false),
            ("other", Rect::new(100.0, 0.0, 60.0, 40.0), false, false),
        ]);
        tree.layout(Size::new(200.0, 120.0), &Mono);
        assert_eq!(
            tree.dispatch(&mouse_down_at(Pos::new(10.0, 10.0))),
            EventResult::Handled
        );
        assert!(tree.primary_capture().is_some());

        let (new_root, new_nodes) = build_stage(&[
            ("grab", Rect::new(0.0, 0.0, 40.0, 40.0), true, false),
            ("other", Rect::new(100.0, 0.0, 60.0, 40.0), false, false),
        ]);
        assert!(!tree.replace_root(new_root));
        tree.layout(Size::new(200.0, 120.0), &Mono);

        assert_eq!(
            tree.primary_capture().map(|cap| cap.target.as_str()),
            Some("grab"),
            "稳定 id 相同的捕获必须跨整树重建保留"
        );
        assert_eq!(
            tree.primary_capture().map(|cap| cap.path.clone()),
            Some(vec![0]),
            "迁移后的路径必须指向新树节点"
        );
        assert_eq!(
            old_nodes[0].lost.get(),
            0,
            "捕获被迁移时旧实例不得收到 lost"
        );

        assert_eq!(
            tree.dispatch(&UiEvent::MouseMove {
                pos: Pos::new(120.0, 10.0)
            }),
            EventResult::Handled
        );
        assert_eq!(*new_nodes[0].log.borrow(), vec!["move"]);
        assert_eq!(*new_nodes[1].log.borrow(), Vec::<&'static str>::new());

        assert_eq!(
            tree.dispatch(&mouse_up_at(Pos::new(120.0, 10.0))),
            EventResult::Handled
        );
        assert!(tree.primary_capture().is_none());
    }

    #[test]
    fn replace_root_notifies_lost_when_new_target_is_missing_or_disabled() {
        let (mut tree, old_nodes) = build_tree(&[
            ("grab", Rect::new(0.0, 0.0, 40.0, 40.0), true, false),
            ("other", Rect::new(100.0, 0.0, 60.0, 40.0), false, false),
        ]);
        tree.layout(Size::new(200.0, 120.0), &Mono);
        assert_eq!(
            tree.dispatch(&mouse_down_at(Pos::new(10.0, 10.0))),
            EventResult::Handled
        );

        let (missing_root, _) =
            build_stage(&[("other", Rect::new(100.0, 0.0, 60.0, 40.0), false, false)]);
        assert!(!tree.replace_root(missing_root));
        assert!(tree.primary_capture().is_none());
        assert_eq!(
            old_nodes[0].lost.get(),
            1,
            "新树缺少目标时必须通知旧捕获丢失"
        );

        // 重新建立捕获，再替换为“同 id 但禁用”的新树。
        tree.layout(Size::new(200.0, 120.0), &Mono);
        let (second_root, _) = build_stage(&[
            ("grab", Rect::new(0.0, 0.0, 40.0, 40.0), true, false),
            ("other", Rect::new(100.0, 0.0, 60.0, 40.0), false, false),
        ]);
        tree.replace_root(second_root);
        tree.layout(Size::new(200.0, 120.0), &Mono);
        assert_eq!(
            tree.dispatch(&mouse_down_at(Pos::new(10.0, 10.0))),
            EventResult::Handled
        );
        assert!(tree.primary_capture().is_some());

        let (disabled_root, _) = build_stage(&[
            ("grab", Rect::new(0.0, 0.0, 40.0, 40.0), true, true),
            ("other", Rect::new(100.0, 0.0, 60.0, 40.0), false, false),
        ]);
        tree.replace_root(disabled_root);
        assert!(tree.primary_capture().is_none());
    }

    struct RestorableCaptureNode {
        id: &'static str,
        rect: Rect,
        disabled: bool,
        dragging: bool,
        lost: Rc<Cell<u32>>,
    }

    impl RestorableCaptureNode {
        fn new(id: &'static str, disabled: bool, lost: Rc<Cell<u32>>) -> Self {
            Self {
                id,
                rect: Rect::ZERO,
                disabled,
                dragging: false,
                lost,
            }
        }
    }

    impl Widget for RestorableCaptureNode {
        fn id(&self) -> &str {
            self.id
        }

        fn is_disabled(&self) -> bool {
            self.disabled
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(40.0, 40.0))
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
            if matches!(event, UiEvent::MouseDown { .. }) && ctx.is_target() {
                self.dragging = true;
                ctx.set_pointer_capture(self.id.to_string());
                EventResult::Handled
            } else {
                EventResult::Ignored
            }
        }

        fn pointer_capture_lost(&mut self) {
            self.dragging = false;
            self.lost.set(self.lost.get() + 1);
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn save_state(&self) -> Option<Box<dyn std::any::Any>> {
            Some(Box::new(self.dragging))
        }

        fn restore_state(&mut self, state: Box<dyn std::any::Any>) {
            if let Ok(dragging) = state.downcast::<bool>() {
                self.dragging = *dragging;
            }
        }
    }

    fn restorable_dragging(tree: &UiTree) -> Option<bool> {
        tree.save_widget_states()
            .get("field")
            .and_then(|state| state.as_ref().downcast_ref::<bool>().copied())
    }

    #[test]
    fn replace_root_with_states_clears_restored_capture_for_disabled_target() {
        let old_lost = Rc::new(Cell::new(0));
        let mut tree = UiTree::new(Box::new(RestorableCaptureNode::new(
            "field",
            false,
            Rc::clone(&old_lost),
        )));
        tree.layout(Size::new(200.0, 120.0), &Mono);
        assert_eq!(
            tree.dispatch(&mouse_down_at(Pos::new(10.0, 10.0))),
            EventResult::Handled
        );
        assert!(tree.primary_capture().is_some());
        assert_eq!(restorable_dragging(&tree), Some(true));

        let states = tree.save_widget_states();
        let new_lost = Rc::new(Cell::new(0));
        let new_root = RestorableCaptureNode::new("field", true, Rc::clone(&new_lost));
        assert!(!tree.replace_root_with_widget_states(Box::new(new_root), states));
        assert!(tree.primary_capture().is_none());
        assert_eq!(old_lost.get(), 1, "旧实例必须收到捕获丢失");
        assert_eq!(
            restorable_dragging(&tree),
            Some(false),
            "禁用目标恢复快照后不得保留旧的拖拽态"
        );
        assert_eq!(
            new_lost.get(),
            1,
            "新实例恢复快照后必须再收到一次捕获丢失通知"
        );
    }

    #[test]
    fn pointer_aware_receives_pointer_events_and_legacy_receives_mouse_translation() {
        let (mut tree, nodes) = build_probe_tree(&[
            ProbeSpec::new("pointer", Rect::new(0.0, 0.0, 40.0, 40.0)).pointer_aware(),
            ProbeSpec::new("legacy", Rect::new(60.0, 0.0, 40.0, 40.0)),
        ]);
        tree.layout(Size::new(200.0, 120.0), &Mono);
        let touch = PointerId::new(7);

        assert_eq!(
            tree.dispatch(&pointer_down_at(
                touch,
                PointerKind::Touch,
                Pos::new(10.0, 10.0)
            )),
            EventResult::Handled
        );
        {
            let log = nodes[0].log.borrow();
            assert_eq!(log.len(), 1);
            assert_eq!(log[0].phase, EventPhase::Target);
            assert!(matches!(
                log[0].event,
                UiEvent::PointerDown { pointer, kind: PointerKind::Touch, .. }
                    if pointer == touch
            ));
            assert_eq!(log[0].pointer_id, Some(touch));
            assert_eq!(log[0].pointer_kind, PointerKind::Touch);
        }

        assert_eq!(
            tree.dispatch(&pointer_up_at(
                touch,
                PointerKind::Touch,
                Pos::new(10.0, 10.0)
            )),
            EventResult::Handled
        );
        assert!(matches!(
            nodes[0].log.borrow().last().unwrap().event,
            UiEvent::PointerUp { pointer, .. } if pointer == touch
        ));

        assert_eq!(
            tree.dispatch(&pointer_down_at(
                touch,
                PointerKind::Touch,
                Pos::new(70.0, 10.0)
            )),
            EventResult::Handled
        );
        {
            let log = nodes[1].log.borrow();
            assert_eq!(log.len(), 1);
            assert!(matches!(
                log[0].event,
                UiEvent::MouseDown {
                    button: MouseButton::Left,
                    ..
                }
            ));
            assert_eq!(log[0].pointer_id, Some(touch));
            assert_eq!(log[0].pointer_kind, PointerKind::Touch);
        }

        assert_eq!(
            tree.dispatch(&UiEvent::MouseMove {
                pos: Pos::new(5.0, 5.0)
            }),
            EventResult::Handled
        );
        {
            let log = nodes[0].log.borrow();
            let last = log.last().unwrap();
            assert!(matches!(last.event, UiEvent::MouseMove { .. }));
            assert_eq!(last.pointer_id, Some(PointerId::MOUSE));
            assert_eq!(last.pointer_kind, PointerKind::Mouse);
        }
    }

    #[test]
    fn two_pointers_keep_independent_captures_and_routing() {
        let (mut tree, nodes) = build_probe_tree(&[
            ProbeSpec::new("a", Rect::new(0.0, 0.0, 40.0, 40.0))
                .pointer_aware()
                .grab(),
            ProbeSpec::new("b", Rect::new(100.0, 0.0, 40.0, 40.0))
                .pointer_aware()
                .grab(),
        ]);
        tree.layout(Size::new(200.0, 120.0), &Mono);
        let first = PointerId::new(11);
        let second = PointerId::new(12);

        assert_eq!(
            tree.dispatch(&pointer_down_at(
                first,
                PointerKind::Touch,
                Pos::new(10.0, 10.0)
            )),
            EventResult::Handled
        );
        assert_eq!(
            tree.dispatch(&pointer_down_at(
                second,
                PointerKind::Touch,
                Pos::new(110.0, 10.0)
            )),
            EventResult::Handled
        );
        assert_eq!(
            tree.capture_for(first).map(|cap| cap.target.as_str()),
            Some("a")
        );
        assert_eq!(
            tree.capture_for(second).map(|cap| cap.target.as_str()),
            Some("b")
        );

        assert_eq!(
            tree.dispatch(&pointer_move_at(
                first,
                PointerKind::Touch,
                Pos::new(110.0, 10.0)
            )),
            EventResult::Handled
        );
        assert_eq!(
            tree.dispatch(&pointer_move_at(
                second,
                PointerKind::Touch,
                Pos::new(10.0, 10.0)
            )),
            EventResult::Handled
        );
        assert_eq!(
            tree.dispatch(&pointer_up_at(
                first,
                PointerKind::Touch,
                Pos::new(110.0, 10.0)
            )),
            EventResult::Handled
        );
        assert!(tree.capture_for(first).is_none());
        assert_eq!(
            tree.capture_for(second).map(|cap| cap.target.as_str()),
            Some("b")
        );

        assert_eq!(
            tree.dispatch(&pointer_move_at(
                second,
                PointerKind::Touch,
                Pos::new(160.0, 30.0)
            )),
            EventResult::Handled
        );
        assert_eq!(
            tree.dispatch(&pointer_up_at(
                second,
                PointerKind::Touch,
                Pos::new(160.0, 30.0)
            )),
            EventResult::Handled
        );
        assert!(tree.captures.is_empty());

        let first_log = nodes[0].log.borrow();
        assert_eq!(first_log.len(), 3);
        assert!(matches!(first_log[0].event, UiEvent::PointerDown { .. }));
        assert!(matches!(first_log[1].event, UiEvent::PointerMove { .. }));
        assert!(matches!(first_log[2].event, UiEvent::PointerUp { .. }));
        assert!(first_log
            .iter()
            .all(|entry| entry.pointer_id == Some(first)));

        let second_log = nodes[1].log.borrow();
        assert_eq!(second_log.len(), 4);
        assert_eq!(
            second_log
                .iter()
                .filter(|entry| matches!(entry.event, UiEvent::PointerMove { .. }))
                .count(),
            2
        );
        assert!(second_log
            .iter()
            .all(|entry| entry.pointer_id == Some(second)));
    }

    #[test]
    fn explicit_release_after_move_only_clears_current_pointer_capture() {
        let (mut tree, nodes) = build_probe_tree(&[
            ProbeSpec::new("a", Rect::new(0.0, 0.0, 40.0, 40.0))
                .pointer_aware()
                .grab()
                .release_on_move(),
            ProbeSpec::new("b", Rect::new(100.0, 0.0, 40.0, 40.0))
                .pointer_aware()
                .grab(),
        ]);
        tree.layout(Size::new(200.0, 120.0), &Mono);
        let first = PointerId::new(21);
        let second = PointerId::new(22);

        tree.dispatch(&pointer_down_at(
            first,
            PointerKind::Pen,
            Pos::new(10.0, 10.0),
        ));
        tree.dispatch(&pointer_down_at(
            second,
            PointerKind::Touch,
            Pos::new(110.0, 10.0),
        ));
        assert_eq!(tree.captures.len(), 2);

        assert_eq!(
            tree.dispatch(&pointer_move_at(
                first,
                PointerKind::Pen,
                Pos::new(170.0, 10.0)
            )),
            EventResult::Handled
        );
        assert!(tree.capture_for(first).is_none());
        assert_eq!(
            tree.capture_for(second).map(|cap| cap.target.as_str()),
            Some("b")
        );

        assert_eq!(
            tree.dispatch(&pointer_move_at(
                second,
                PointerKind::Touch,
                Pos::new(170.0, 10.0)
            )),
            EventResult::Handled
        );
        assert!(tree.capture_for(second).is_some());
        assert_eq!(
            tree.dispatch(&pointer_up_at(
                second,
                PointerKind::Touch,
                Pos::new(170.0, 10.0)
            )),
            EventResult::Handled
        );
        assert!(tree.captures.is_empty());
        assert_eq!(nodes[0].log.borrow().len(), 2);
        assert_eq!(nodes[1].log.borrow().len(), 3);
    }

    #[test]
    fn pointer_cancel_ends_only_that_pointer_without_click_or_up() {
        let (mut tree, nodes) = build_probe_tree(&[
            ProbeSpec::new("aware", Rect::new(0.0, 0.0, 40.0, 40.0))
                .pointer_aware()
                .grab(),
            ProbeSpec::new("legacy", Rect::new(60.0, 0.0, 40.0, 40.0)).grab(),
        ]);
        tree.layout(Size::new(200.0, 120.0), &Mono);
        let first = PointerId::new(31);
        let second = PointerId::new(32);

        tree.dispatch(&pointer_down_at(
            first,
            PointerKind::Touch,
            Pos::new(10.0, 10.0),
        ));
        tree.dispatch(&pointer_down_at(
            second,
            PointerKind::Touch,
            Pos::new(70.0, 10.0),
        ));
        assert_eq!(tree.captures.len(), 2);
        assert_eq!(
            tree.capture_for(second).map(|cap| cap.target.as_str()),
            Some("legacy")
        );

        assert_eq!(
            tree.dispatch(&pointer_cancel_at(
                first,
                PointerKind::Touch,
                Pos::new(10.0, 10.0)
            )),
            EventResult::Handled
        );
        assert!(tree.capture_for(first).is_none());
        assert_eq!(
            tree.capture_for(second).map(|cap| cap.target.as_str()),
            Some("legacy")
        );
        assert_eq!(nodes[0].lost.get(), 0);
        {
            let log = nodes[0].log.borrow();
            assert_eq!(log.len(), 2);
            assert!(
                matches!(log[1].event, UiEvent::PointerCancel { pointer, .. } if pointer == first)
            );
            assert!(!log.iter().any(|entry| matches!(
                entry.event,
                UiEvent::PointerUp { .. } | UiEvent::MouseUp { .. }
            )));
        }

        assert_eq!(
            tree.dispatch(&pointer_cancel_at(
                second,
                PointerKind::Touch,
                Pos::new(70.0, 10.0)
            )),
            EventResult::Handled
        );
        assert!(tree.captures.is_empty());
        assert_eq!(nodes[1].lost.get(), 1);
        {
            let log = nodes[1].log.borrow();
            assert_eq!(log.len(), 1);
            assert!(matches!(log[0].event, UiEvent::MouseDown { .. }));
            assert!(
                !log.iter()
                    .any(|entry| matches!(entry.event, UiEvent::MouseUp { .. })),
                "取消不得合成为 MouseUp"
            );
        }
    }

    #[test]
    fn window_deactivation_clears_all_pointer_captures() {
        let (mut tree, nodes) = build_probe_tree(&[
            ProbeSpec::new("a", Rect::new(0.0, 0.0, 40.0, 40.0))
                .pointer_aware()
                .grab(),
            ProbeSpec::new("b", Rect::new(100.0, 0.0, 40.0, 40.0))
                .pointer_aware()
                .grab(),
        ]);
        tree.layout(Size::new(200.0, 120.0), &Mono);
        tree.dispatch(&pointer_down_at(
            PointerId::new(41),
            PointerKind::Touch,
            Pos::new(10.0, 10.0),
        ));
        tree.dispatch(&pointer_down_at(
            PointerId::new(42),
            PointerKind::Touch,
            Pos::new(110.0, 10.0),
        ));
        assert_eq!(tree.captures.len(), 2);

        assert!(tree.notify_pointer_capture_lost());
        assert!(tree.captures.is_empty());
        assert_eq!(nodes[0].lost.get(), 1);
        assert_eq!(nodes[1].lost.get(), 1);
        assert!(tree.pointer_button.is_none());
        assert!(tree.dismiss_guards.is_empty());
        assert!(!tree.notify_pointer_capture_lost());
        assert_eq!(nodes[0].lost.get(), 1);
        assert_eq!(nodes[1].lost.get(), 1);
    }

    #[test]
    fn removing_earlier_sibling_recomputes_remaining_capture_paths() {
        let (mut tree, nodes) = build_probe_tree(&[
            ProbeSpec::new("a", Rect::new(0.0, 0.0, 30.0, 40.0))
                .pointer_aware()
                .grab(),
            ProbeSpec::new("b", Rect::new(40.0, 0.0, 30.0, 40.0))
                .pointer_aware()
                .grab(),
            ProbeSpec::new("c", Rect::new(80.0, 0.0, 30.0, 40.0))
                .pointer_aware()
                .grab(),
        ]);
        tree.layout(Size::new(200.0, 120.0), &Mono);
        let first = PointerId::new(51);
        let second = PointerId::new(52);
        tree.dispatch(&pointer_down_at(
            first,
            PointerKind::Touch,
            Pos::new(50.0, 10.0),
        ));
        tree.dispatch(&pointer_down_at(
            second,
            PointerKind::Touch,
            Pos::new(90.0, 10.0),
        ));
        assert_eq!(tree.capture_for(first).unwrap().path, vec![1]);
        assert_eq!(tree.capture_for(second).unwrap().path, vec![2]);

        assert!(tree.remove_node("a"));
        assert_eq!(tree.capture_for(first).unwrap().path, vec![0]);
        assert_eq!(tree.capture_for(second).unwrap().path, vec![1]);
        assert_eq!(nodes[0].lost.get(), 0);
        assert_eq!(nodes[1].lost.get(), 0);
        assert_eq!(nodes[2].lost.get(), 0);

        tree.layout(Size::new(200.0, 120.0), &Mono);
        assert_eq!(
            tree.dispatch(&pointer_move_at(
                first,
                PointerKind::Touch,
                Pos::new(190.0, 10.0)
            )),
            EventResult::Handled
        );
        assert_eq!(
            tree.dispatch(&pointer_move_at(
                second,
                PointerKind::Touch,
                Pos::new(190.0, 10.0)
            )),
            EventResult::Handled
        );
        assert_eq!(nodes[1].log.borrow().len(), 2);
        assert_eq!(nodes[2].log.borrow().len(), 2);
    }

    #[test]
    fn prevent_default_from_capture_reports_outcome_without_stopping_delivery() {
        let (mut tree, nodes) = build_probe_tree_with(
            &[ProbeSpec::new("target", Rect::new(0.0, 0.0, 40.0, 40.0)).pointer_aware()],
            true,
        );
        tree.layout(Size::new(200.0, 120.0), &Mono);
        let pointer = PointerId::new(61);

        let outcome = tree.dispatch_event(&pointer_down_at(
            pointer,
            PointerKind::Touch,
            Pos::new(10.0, 10.0),
        ));
        assert_eq!(outcome.result, EventResult::Handled);
        assert!(outcome.default_prevented);
        {
            let log = nodes[0].log.borrow();
            assert_eq!(log.len(), 1);
            assert!(log[0].default_prevented);
        }

        let outcome = tree.dispatch_event(&pointer_move_at(
            pointer,
            PointerKind::Touch,
            Pos::new(10.0, 10.0),
        ));
        assert_eq!(outcome.result, EventResult::Handled);
        assert!(!outcome.default_prevented);

        let (mut tree, nodes) =
            build_probe_tree(&[ProbeSpec::new("target", Rect::new(0.0, 0.0, 40.0, 40.0))
                .pointer_aware()
                .prevent_default()]);
        tree.layout(Size::new(200.0, 120.0), &Mono);
        let outcome = tree.dispatch_event(&pointer_down_at(
            pointer,
            PointerKind::Touch,
            Pos::new(10.0, 10.0),
        ));
        assert_eq!(outcome.result, EventResult::Handled);
        assert!(outcome.default_prevented);
        {
            let log = nodes[0].log.borrow();
            assert_eq!(log.len(), 1);
            assert!(!log[0].default_prevented);
        }
    }

    #[test]
    fn focus_visibility_tracks_pointer_keyboard_and_programmatic_sources() {
        let (mut tree, nodes) = build_probe_tree(&[
            ProbeSpec::new("first", Rect::new(0.0, 0.0, 40.0, 40.0))
                .pointer_aware()
                .focusable()
                .request_focus(),
            ProbeSpec::new("second", Rect::new(60.0, 0.0, 40.0, 40.0))
                .pointer_aware()
                .focusable()
                .request_focus(),
        ]);
        tree.layout(Size::new(200.0, 120.0), &Mono);
        let pointer = PointerId::new(71);

        assert_eq!(
            tree.dispatch(&pointer_down_at(
                pointer,
                PointerKind::Mouse,
                Pos::new(10.0, 10.0)
            )),
            EventResult::Handled
        );
        assert_eq!(tree.focus(), Some("first"));
        assert_eq!(tree.focus_source(), Some(FocusSource::Pointer));
        assert!(!tree.focus_visible());
        assert_eq!(last_focus_visibility(&nodes[0].log, true), Some(false));

        assert!(tree.set_focus(Some("first".to_string())).is_ok());
        assert_eq!(tree.focus_source(), Some(FocusSource::Programmatic));
        assert!(tree.focus_visible());
        assert_eq!(last_focus_visibility(&nodes[0].log, true), Some(true));

        assert_eq!(
            tree.dispatch(&pointer_down_at(
                pointer,
                PointerKind::Mouse,
                Pos::new(10.0, 10.0)
            )),
            EventResult::Handled
        );
        assert_eq!(tree.focus_source(), Some(FocusSource::Pointer));
        assert!(!tree.focus_visible());
        assert_eq!(last_focus_visibility(&nodes[0].log, true), Some(false));

        assert!(tree.set_focus(Some("first".to_string())).is_ok());
        assert!(tree.focus_visible());
        let tab = UiEvent::Key {
            key: crate::event::Key::Tab,
            modifiers: Modifiers::default(),
        };
        assert_eq!(tree.dispatch(&tab), EventResult::Redraw);
        assert_eq!(tree.focus(), Some("second"));
        assert_eq!(tree.focus_source(), Some(FocusSource::Keyboard));
        assert!(tree.focus_visible());
        assert_eq!(last_focus_visibility(&nodes[1].log, true), Some(true));

        assert_eq!(
            tree.dispatch(&pointer_down_at(
                PointerId::new(72),
                PointerKind::Mouse,
                Pos::new(70.0, 10.0)
            )),
            EventResult::Handled
        );
        assert_eq!(tree.focus_source(), Some(FocusSource::Pointer));
        assert!(!tree.focus_visible());
        assert_eq!(last_focus_visibility(&nodes[1].log, true), Some(false));

        assert!(tree.set_focus(None).is_ok());
        assert_eq!(tree.focus(), None);
        assert_eq!(tree.focus_source(), None);
        assert!(!tree.focus_visible());
        assert!(tree.set_focus(Some("first".to_string())).is_ok());
        assert_eq!(tree.focus_source(), Some(FocusSource::Programmatic));
        assert!(tree.focus_visible());
        assert_eq!(last_focus_visibility(&nodes[0].log, true), Some(true));
    }

    #[test]
    fn replace_root_preserves_focus_source_and_ring_visibility() {
        let (mut tree, _) = build_probe_tree(&[
            ProbeSpec::new("first", Rect::new(0.0, 0.0, 40.0, 40.0))
                .pointer_aware()
                .focusable()
                .request_focus(),
            ProbeSpec::new("second", Rect::new(60.0, 0.0, 40.0, 40.0))
                .pointer_aware()
                .focusable()
                .request_focus(),
        ]);
        tree.layout(Size::new(200.0, 120.0), &Mono);
        let pointer = PointerId::new(91);
        assert_eq!(
            tree.dispatch(&pointer_down_at(
                pointer,
                PointerKind::Mouse,
                Pos::new(10.0, 10.0)
            )),
            EventResult::Handled
        );
        assert_eq!(tree.focus_source(), Some(FocusSource::Pointer));
        assert!(!tree.focus_visible());

        let (pointer_stage, pointer_nodes) = build_probe_stage(
            &[
                ProbeSpec::new("first", Rect::new(0.0, 0.0, 40.0, 40.0))
                    .pointer_aware()
                    .focusable()
                    .request_focus(),
                ProbeSpec::new("second", Rect::new(60.0, 0.0, 40.0, 40.0))
                    .pointer_aware()
                    .focusable()
                    .request_focus(),
            ],
            false,
        );
        assert!(tree.replace_root(pointer_stage));
        assert_eq!(tree.focus(), Some("first"));
        assert_eq!(tree.focus_source(), Some(FocusSource::Pointer));
        assert!(!tree.focus_visible());
        assert_eq!(
            last_focus_visibility(&pointer_nodes[0].log, true),
            Some(false),
            "指针焦点重建后不得意外显示焦点环"
        );

        tree.layout(Size::new(200.0, 120.0), &Mono);
        assert_eq!(
            tree.dispatch(&UiEvent::Key {
                key: crate::event::Key::Tab,
                modifiers: Modifiers::default(),
            }),
            EventResult::Redraw
        );
        assert_eq!(tree.focus(), Some("second"));
        assert_eq!(tree.focus_source(), Some(FocusSource::Keyboard));
        assert!(tree.focus_visible());

        let (keyboard_stage, keyboard_nodes) = build_probe_stage(
            &[
                ProbeSpec::new("first", Rect::new(0.0, 0.0, 40.0, 40.0))
                    .pointer_aware()
                    .focusable()
                    .request_focus(),
                ProbeSpec::new("second", Rect::new(60.0, 0.0, 40.0, 40.0))
                    .pointer_aware()
                    .focusable()
                    .request_focus(),
            ],
            false,
        );
        assert!(tree.replace_root(keyboard_stage));
        assert_eq!(tree.focus(), Some("second"));
        assert_eq!(tree.focus_source(), Some(FocusSource::Keyboard));
        assert!(tree.focus_visible());
        assert_eq!(
            last_focus_visibility(&keyboard_nodes[1].log, true),
            Some(true),
            "键盘焦点重建后必须保持焦点环可见"
        );
    }

    #[test]
    fn pointer_cancel_without_capture_routes_to_open_popup() {
        let (mut tree, main_nodes) =
            build_probe_tree(&[
                ProbeSpec::new("main", Rect::new(0.0, 0.0, 40.0, 40.0)).pointer_aware()
            ]);
        tree.layout(Size::new(200.0, 120.0), &Mono);

        let (popup, popup_handle) =
            make_probe(&ProbeSpec::new("popup", Rect::new(0.0, 0.0, 60.0, 30.0)).pointer_aware());
        assert!(tree.open_popup(popup, Rect::new(10.0, 60.0, 80.0, 30.0)));
        tree.layout(Size::new(200.0, 120.0), &Mono);
        let popup_rect = tree.popups[0].rect;
        assert!(!popup_rect.is_empty());
        let pos = Pos::new(popup_rect.x + 5.0, popup_rect.y + 5.0);
        let pointer = PointerId::new(81);

        assert_eq!(
            tree.dispatch(&pointer_down_at(pointer, PointerKind::Touch, pos)),
            EventResult::Handled
        );
        assert!(tree.captures.is_empty());
        assert!(main_nodes[0].log.borrow().is_empty());
        assert!(matches!(
            popup_handle.log.borrow()[0].event,
            UiEvent::PointerDown { .. }
        ));

        assert_eq!(
            tree.dispatch(&pointer_cancel_at(pointer, PointerKind::Touch, pos)),
            EventResult::Handled
        );
        assert!(main_nodes[0].log.borrow().is_empty());
        assert!(popup_handle
            .log
            .borrow()
            .iter()
            .any(|entry| matches!(entry.event, UiEvent::PointerCancel { .. })));
    }

    #[test]
    fn hover_only_for_hover_capable_pointer_and_cancel_clears_pen_hover() {
        let (mut tree, nodes) =
            build_probe_tree(&[
                ProbeSpec::new("hover", Rect::new(0.0, 0.0, 40.0, 40.0)).pointer_aware()
            ]);
        tree.layout(Size::new(200.0, 120.0), &Mono);
        let touch = PointerId::new(91);
        let pen = PointerId::new(92);

        tree.dispatch(&pointer_move_at(
            touch,
            PointerKind::Touch,
            Pos::new(10.0, 10.0),
        ));
        assert!(tree.hovered.is_none());

        tree.dispatch(&pointer_move_at(
            pen,
            PointerKind::Pen,
            Pos::new(10.0, 10.0),
        ));
        assert_eq!(tree.hovered.as_deref(), Some("hover"));

        assert_eq!(
            tree.dispatch(&pointer_cancel_at(
                pen,
                PointerKind::Pen,
                Pos::new(10.0, 10.0)
            )),
            EventResult::Handled
        );
        assert!(tree.hovered.is_none());
        assert!(nodes[0].log.borrow().iter().any(
            |entry| matches!(entry.event, UiEvent::PointerCancel { pointer, .. } if pointer == pen)
        ));
    }

    #[test]
    fn dismiss_guard_is_scoped_per_pointer() {
        let (mut tree, main_nodes) =
            build_probe_tree(&[
                ProbeSpec::new("main", Rect::new(0.0, 0.0, 40.0, 40.0)).pointer_aware()
            ]);
        tree.layout(Size::new(200.0, 120.0), &Mono);
        let (popup, _popup_handle) =
            make_probe(&ProbeSpec::new("popup", Rect::new(0.0, 0.0, 60.0, 30.0)).pointer_aware());
        assert!(tree.open_popup(popup, Rect::new(100.0, 50.0, 60.0, 30.0)));
        tree.layout(Size::new(200.0, 120.0), &Mono);
        assert!(!tree.popups[0].rect.contains(Pos::new(10.0, 10.0)));

        let first = PointerId::new(101);
        let second = PointerId::new(102);
        assert_eq!(
            tree.dispatch(&pointer_down_at(
                first,
                PointerKind::Mouse,
                Pos::new(10.0, 10.0)
            )),
            EventResult::Handled
        );
        assert!(tree.popups.is_empty());
        assert!(tree
            .dismiss_guards
            .iter()
            .any(|guard| guard.pointer == first));
        assert!(main_nodes[0].log.borrow().is_empty());

        assert_eq!(
            tree.dispatch(&pointer_down_at(
                second,
                PointerKind::Mouse,
                Pos::new(10.0, 10.0)
            )),
            EventResult::Handled
        );
        assert!(tree
            .dismiss_guards
            .iter()
            .any(|guard| guard.pointer == first));
        assert_eq!(
            tree.dispatch(&pointer_up_at(
                second,
                PointerKind::Mouse,
                Pos::new(10.0, 10.0)
            )),
            EventResult::Handled
        );
        assert_eq!(main_nodes[0].log.borrow().len(), 2);

        assert_eq!(
            tree.dispatch(&pointer_up_at(
                first,
                PointerKind::Mouse,
                Pos::new(10.0, 10.0)
            )),
            EventResult::Handled
        );
        assert_eq!(
            main_nodes[0].log.borrow().len(),
            2,
            "第一根指针的配对抬起必须被点外关闭守卫吞掉"
        );
        assert!(tree.dismiss_guards.is_empty());
    }

    #[test]
    fn modal_popup_capture_routes_drag_and_release_while_background_capture_is_rejected() {
        let background_log = Rc::new(RefCell::new(Vec::new()));
        let background_lost = Rc::new(Cell::new(0));
        let background = CaptureNode {
            id: "background",
            rect: Rect::new(0.0, 0.0, 40.0, 40.0),
            grab_on_down: true,
            disabled: Rc::new(Cell::new(false)),
            log: Rc::clone(&background_log),
            lost: Rc::clone(&background_lost),
        };
        let root = CaptureStage::new(
            vec![Box::new(background)],
            vec![("background", Rect::new(0.0, 0.0, 40.0, 40.0))],
        );
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(300.0, 200.0), &Mono);

        let modal_rect = Rect::new(40.0, 20.0, 40.0, 40.0);
        let modal_log = Rc::new(RefCell::new(Vec::new()));
        let modal_lost = Rc::new(Cell::new(0));
        let modal_grab = CaptureNode {
            id: "modal-grab",
            rect: modal_rect,
            grab_on_down: true,
            disabled: Rc::new(Cell::new(false)),
            log: Rc::clone(&modal_log),
            lost: Rc::clone(&modal_lost),
        };
        let mut modal_root =
            CaptureStage::new(vec![Box::new(modal_grab)], vec![("modal-grab", modal_rect)]);
        modal_root.id = "modal-stage";
        assert!(tree.open_modal_popup(Box::new(modal_root), Rect::ZERO));
        tree.layout(Size::new(300.0, 200.0), &Mono);
        assert!(
            tree.popup_rect("modal-stage")
                .is_some_and(|rect| rect.contains(Pos::new(60.0, 40.0))),
            "模态浮层必须覆盖其内部捕获目标"
        );

        let background_capture = tree
            .resolve_capture(
                "background",
                PointerId::MOUSE,
                PointerKind::Mouse,
                Some(MouseButton::Left),
            )
            .expect("background capture descriptor");
        assert!(
            !tree.capture_is_valid(&background_capture),
            "模态浮层打开后，主树捕获必须被拒绝"
        );
        let modal_capture = tree
            .resolve_capture(
                "modal-grab",
                PointerId::MOUSE,
                PointerKind::Mouse,
                Some(MouseButton::Left),
            )
            .expect("modal capture descriptor");
        assert!(
            tree.capture_is_valid(&modal_capture),
            "顶层模态浮层自身的捕获必须有效"
        );

        assert_eq!(
            tree.dispatch(&mouse_down_at(Pos::new(60.0, 40.0))),
            EventResult::Handled
        );
        assert_eq!(
            tree.primary_capture()
                .map(|capture| capture.target.as_str()),
            Some("modal-grab"),
            "模态内按下必须成功安装捕获"
        );
        assert!(background_log.borrow().is_empty());

        assert_eq!(
            tree.dispatch(&UiEvent::MouseMove {
                pos: Pos::new(280.0, 180.0)
            }),
            EventResult::Handled
        );
        assert_eq!(
            tree.primary_capture()
                .map(|capture| capture.target.as_str()),
            Some("modal-grab"),
            "移出模态矩形后仍应由同一捕获接收 Move"
        );
        assert_eq!(*modal_log.borrow(), vec!["down", "move"]);
        assert!(background_log.borrow().is_empty());

        assert_eq!(
            tree.dispatch(&mouse_up_at(Pos::new(280.0, 180.0))),
            EventResult::Handled
        );
        assert_eq!(*modal_log.borrow(), vec!["down", "move", "up"]);
        assert!(tree.primary_capture().is_none());
        assert!(background_log.borrow().is_empty());
        assert_eq!(background_lost.get(), 0);
        assert_eq!(modal_lost.get(), 0);
    }
}

#[cfg(test)]
mod focus_scope_tests {
    use super::*;
    use crate::event::{EventResult, Key, Modifiers};
    use crate::layout::LayoutCache;
    use crate::Constraints;

    struct Metrics;

    impl TextMetrics for Metrics {
        fn measure_text(&self, text: &str, _style: &crate::TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn line_height(&self, _style: &crate::TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    struct ScopeNode {
        id: &'static str,
        kids: Vec<Box<dyn Widget>>,
        rect: Rect,
        focusable: bool,
        modal: bool,
        open: bool,
    }

    impl ScopeNode {
        fn new(id: &'static str, focusable: bool, modal: bool, kids: Vec<Box<dyn Widget>>) -> Self {
            Self {
                id,
                kids,
                rect: Rect::ZERO,
                focusable,
                modal,
                open: true,
            }
        }
    }

    impl Widget for ScopeNode {
        fn id(&self) -> &str {
            self.id
        }

        fn focusable(&self) -> bool {
            self.focusable
        }

        fn is_modal(&self) -> bool {
            self.modal
        }

        fn is_open(&self) -> bool {
            self.open
        }

        fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
            Some(self)
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(120.0, 40.0))
        }

        fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
            self.rect = rect;
            for (index, child) in self.kids.iter_mut().enumerate() {
                child.arrange(
                    Rect::new(
                        rect.x + 8.0,
                        rect.y + 8.0 + index as f32 * 24.0,
                        (rect.w - 16.0).max(1.0),
                        20.0,
                    ),
                    metrics,
                    cache,
                );
            }
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn children(&self) -> &[Box<dyn Widget>] {
            &self.kids
        }

        fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
            Some(&mut self.kids)
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    fn leaf(id: &'static str) -> Box<dyn Widget> {
        Box::new(ScopeNode::new(id, true, false, Vec::new()))
    }

    fn scoped_tree() -> UiTree {
        let root = ScopeNode::new(
            "root",
            false,
            false,
            vec![
                leaf("outside-a"),
                Box::new(ScopeNode::new(
                    "panel",
                    false,
                    false,
                    vec![
                        leaf("inner-a"),
                        Box::new(ScopeNode::new(
                            "group",
                            false,
                            false,
                            vec![leaf("deep-a"), leaf("deep-b")],
                        )),
                        leaf("inner-b"),
                    ],
                )),
                leaf("outside-b"),
            ],
        );
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(320.0, 200.0), &Metrics);
        tree
    }

    fn modal_tree() -> UiTree {
        let root = ScopeNode::new(
            "root",
            false,
            false,
            vec![
                leaf("outside-a"),
                leaf("outside-b"),
                Box::new(ScopeNode::new(
                    "dialog",
                    false,
                    true,
                    vec![leaf("dialog-a"), leaf("dialog-b")],
                )),
            ],
        );
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(320.0, 200.0), &Metrics);
        tree
    }

    fn scoped_dialog_tree() -> UiTree {
        let root = ScopeNode::new(
            "root",
            false,
            false,
            vec![
                leaf("outside-a"),
                Box::new(ScopeNode::new(
                    "panel",
                    false,
                    false,
                    vec![
                        leaf("inner-a"),
                        Box::new(ScopeNode::new(
                            "dialog",
                            false,
                            false,
                            vec![leaf("dialog-a"), leaf("dialog-b")],
                        )),
                        leaf("inner-b"),
                    ],
                )),
                leaf("outside-b"),
            ],
        );
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(320.0, 200.0), &Metrics);
        tree
    }

    fn focus_order_ids(tree: &UiTree) -> Vec<String> {
        tree.focus_order
            .iter()
            .filter_map(|path| tree.node_at_ref(path).map(|node| node.id().to_string()))
            .collect()
    }

    fn set_open(tree: &mut UiTree, id: &str, open: bool) {
        tree.find_mut(id)
            .and_then(|node| node.as_any_mut())
            .and_then(|node| node.downcast_mut::<ScopeNode>())
            .expect("ScopeNode")
            .open = open;
    }

    fn set_modal(tree: &mut UiTree, id: &str, modal: bool) {
        tree.find_mut(id)
            .and_then(|node| node.as_any_mut())
            .and_then(|node| node.downcast_mut::<ScopeNode>())
            .expect("ScopeNode")
            .modal = modal;
    }

    fn relayout(tree: &mut UiTree) {
        tree.mark_layout_dirty("root");
        tree.request_layout();
        tree.layout(Size::new(320.0, 200.0), &Metrics);
    }

    fn tab_event(shift: bool) -> UiEvent {
        UiEvent::Key {
            key: Key::Tab,
            modifiers: Modifiers {
                shift,
                ..Modifiers::default()
            },
        }
    }

    #[test]
    fn focus_scope_confines_focus_and_tab_traversal() {
        let mut tree = scoped_tree();
        assert_eq!(
            focus_order_ids(&tree),
            vec![
                "outside-a",
                "inner-a",
                "deep-a",
                "deep-b",
                "inner-b",
                "outside-b"
            ]
        );
        assert!(tree.set_focus(Some("outside-b".to_string())).is_ok());

        assert!(tree.push_focus_scope("panel", "panel"));
        assert_eq!(tree.active_focus_scope(), Some("panel"));
        assert_eq!(tree.focus_scope_depth(), 1);
        assert_eq!(
            tree.focus(),
            Some("inner-a"),
            "进入作用域时焦点应迁移到第一个可聚焦节点"
        );
        assert_eq!(
            focus_order_ids(&tree),
            vec!["inner-a", "deep-a", "deep-b", "inner-b"]
        );
        assert_eq!(
            tree.set_focus(Some("outside-a".to_string())),
            Err(FocusError::Vetoed)
        );
        assert_eq!(tree.focus(), Some("inner-a"));
        assert_eq!(tree.tab_route(false, false, 0), TabRoute::Traverse);
        assert!(tree.tab_consumed(false, false));

        assert_eq!(tree.dispatch(&tab_event(false)), EventResult::Redraw);
        assert_eq!(tree.focus(), Some("deep-a"));
        assert_eq!(tree.dispatch(&tab_event(false)), EventResult::Redraw);
        assert_eq!(tree.focus(), Some("deep-b"));
        assert_eq!(tree.dispatch(&tab_event(false)), EventResult::Redraw);
        assert_eq!(tree.focus(), Some("inner-b"));
        assert_eq!(
            tree.dispatch(&tab_event(false)),
            EventResult::Redraw,
            "作用域边界必须回绕，不得逃出子树"
        );
        assert_eq!(tree.focus(), Some("inner-a"));
        assert_eq!(tree.dispatch(&tab_event(true)), EventResult::Redraw);
        assert_eq!(tree.focus(), Some("inner-b"));

        assert!(!tree.push_focus_scope("panel", "panel"));
        assert!(!tree.push_focus_scope("", "panel"));
        assert!(!tree.push_focus_scope("missing", "missing"));
        assert_eq!(tree.focus_scope_depth(), 1);
        assert_eq!(tree.active_focus_scope(), Some("panel"));
    }

    #[test]
    fn nested_focus_scopes_trap_deepest_scope_and_restore_stack() {
        let mut tree = scoped_tree();
        assert!(tree.set_focus(Some("outside-b".to_string())).is_ok());
        assert!(tree.push_focus_scope("panel", "panel"));
        assert_eq!(tree.focus(), Some("inner-a"));

        assert!(tree.set_focus(Some("deep-b".to_string())).is_ok());
        assert!(tree.push_focus_scope("group", "group"));
        assert_eq!(tree.active_focus_scope(), Some("group"));
        assert_eq!(tree.focus_scope_depth(), 2);
        assert_eq!(
            focus_order_ids(&tree),
            vec!["deep-a", "deep-b"],
            "内层作用域应进一步收窄 Tab 顺序"
        );
        assert_eq!(
            tree.set_focus(Some("inner-b".to_string())),
            Err(FocusError::Vetoed),
            "外层作用域内的兄弟节点仍在内层作用域之外"
        );
        assert_eq!(
            tree.set_focus(Some("outside-b".to_string())),
            Err(FocusError::Vetoed)
        );
        assert!(
            !tree.push_focus_scope("sibling", "inner-b"),
            "显式作用域必须嵌套在当前活动作用域内"
        );
        assert_eq!(tree.active_focus_scope(), Some("group"));
        assert_eq!(tree.focus_scope_depth(), 2);

        assert!(tree.focus_next(1));
        assert_eq!(tree.focus(), Some("deep-a"));
        assert!(tree.focus_next(1));
        assert_eq!(tree.focus(), Some("deep-b"));
        assert!(tree.focus_next(1));
        assert_eq!(tree.focus(), Some("deep-a"), "内层作用域同样回绕");

        assert_eq!(tree.pop_focus_scope(), Some("group".to_string()));
        assert_eq!(tree.active_focus_scope(), Some("panel"));
        assert_eq!(tree.focus_scope_depth(), 1);
        assert_eq!(
            tree.focus(),
            Some("deep-b"),
            "退出内层作用域应恢复进入前的焦点"
        );
        assert_eq!(
            focus_order_ids(&tree),
            vec!["inner-a", "deep-a", "deep-b", "inner-b"]
        );

        assert!(tree.set_focus(Some("inner-b".to_string())).is_ok());
        assert_eq!(
            tree.set_focus(Some("outside-b".to_string())),
            Err(FocusError::Vetoed)
        );
        assert_eq!(tree.pop_focus_scope(), Some("panel".to_string()));
        assert_eq!(tree.active_focus_scope(), None);
        assert_eq!(tree.focus_scope_depth(), 0);
        assert_eq!(
            tree.focus(),
            Some("outside-b"),
            "退出最外层作用域应恢复进入前的焦点"
        );
        assert_eq!(focus_order_ids(&tree).len(), 6);
        assert_eq!(tree.pop_focus_scope(), None);
    }

    #[test]
    fn focus_scope_pop_falls_back_when_previous_focus_disappeared() {
        let mut tree = scoped_tree();
        assert!(tree.set_focus(Some("outside-a".to_string())).is_ok());
        assert!(tree.push_focus_scope("panel", "panel"));
        assert_eq!(tree.focus(), Some("inner-a"));
        assert!(tree.remove_node("outside-a"));

        assert_eq!(tree.pop_focus_scope(), Some("panel".to_string()));
        assert_eq!(tree.active_focus_scope(), None);
        assert_eq!(tree.focus_scope_depth(), 0);
        assert_eq!(
            tree.focus(),
            Some("inner-a"),
            "旧焦点已不存在时保持当前仍有效的焦点"
        );
    }

    #[test]
    fn focus_scope_tracks_reorder_and_drops_removed_or_closed_roots() {
        let mut tree = scoped_tree();
        assert!(tree.set_focus(Some("outside-a".to_string())).is_ok());
        assert!(tree.push_focus_scope("panel", "panel"));
        assert!(tree.set_focus(Some("inner-b".to_string())).is_ok());

        assert!(tree.remove_node("outside-a"));
        assert_eq!(tree.active_focus_scope(), Some("panel"));
        assert_eq!(
            tree.focus_scopes[0].root,
            vec![0],
            "同层增删后作用域路径必须按 id 重解析"
        );
        assert_eq!(
            tree.set_focus(Some("outside-b".to_string())),
            Err(FocusError::Vetoed)
        );
        assert_eq!(tree.focus(), Some("inner-b"));

        set_open(&mut tree, "panel", false);
        relayout(&mut tree);
        assert_eq!(tree.active_focus_scope(), None);
        assert_eq!(tree.focus_scope_depth(), 0);
        assert_eq!(tree.focus(), None);
        assert_eq!(focus_order_ids(&tree), vec!["outside-b"]);

        set_open(&mut tree, "panel", true);
        relayout(&mut tree);
        assert_eq!(
            tree.active_focus_scope(),
            None,
            "关闭的根不能在被重新打开后复活旧作用域"
        );
        assert_eq!(
            focus_order_ids(&tree),
            vec!["inner-a", "deep-a", "deep-b", "inner-b", "outside-b"]
        );

        assert!(tree.push_focus_scope("panel-again", "panel"));
        assert_eq!(tree.focus(), Some("inner-a"));
        assert!(tree.remove_node("panel"));
        assert_eq!(tree.active_focus_scope(), None);
        assert_eq!(tree.focus_scope_depth(), 0);
        assert_eq!(tree.focus(), None);
    }

    #[test]
    fn modal_scope_takes_priority_over_explicit_focus_scopes() {
        let mut tree = modal_tree();
        assert_eq!(
            tree.focus(),
            Some("dialog-a"),
            "模态打开后应自动聚焦模态内第一个节点"
        );
        assert!(
            !tree.push_focus_scope("outside", "outside-a"),
            "模态存在时不能在模态外建立焦点作用域"
        );
        assert_eq!(tree.active_focus_scope(), None);

        assert!(tree.push_focus_scope("dialog-scope", "dialog"));
        assert_eq!(tree.active_focus_scope(), Some("dialog-scope"));
        assert_eq!(tree.focus(), Some("dialog-a"));
        assert_eq!(
            tree.set_focus(Some("outside-b".to_string())),
            Err(FocusError::Vetoed)
        );
        assert!(tree.set_focus(Some("dialog-b".to_string())).is_ok());
        assert_eq!(tree.pop_focus_scope(), Some("dialog-scope".to_string()));
        assert_eq!(tree.active_focus_scope(), None);
        assert_eq!(tree.focus(), Some("dialog-a"));
        assert_eq!(
            tree.set_focus(Some("outside-a".to_string())),
            Err(FocusError::Vetoed),
            "显式作用域退出后 Modal 仍然限制背景焦点"
        );
    }

    #[test]
    fn nested_modal_remains_stricter_and_explicit_scope_resumes_after_close() {
        let mut tree = scoped_dialog_tree();
        assert!(tree.set_focus(Some("outside-a".to_string())).is_ok());
        assert!(tree.push_focus_scope("panel", "panel"));
        assert_eq!(tree.focus(), Some("inner-a"));

        set_modal(&mut tree, "dialog", true);
        relayout(&mut tree);
        assert_eq!(tree.focus(), Some("dialog-a"));
        assert!(tree.push_focus_scope("dialog-scope", "dialog"));
        assert_eq!(tree.active_focus_scope(), Some("dialog-scope"));
        assert_eq!(tree.focus(), Some("dialog-a"));
        assert_eq!(
            tree.set_focus(Some("inner-b".to_string())),
            Err(FocusError::Vetoed)
        );
        assert_eq!(tree.pop_focus_scope(), Some("dialog-scope".to_string()));
        assert_eq!(tree.active_focus_scope(), Some("panel"));
        assert_eq!(tree.focus(), Some("dialog-a"));
        assert_eq!(
            tree.set_focus(Some("inner-b".to_string())),
            Err(FocusError::Vetoed),
            "Modal 即使已退出显式 dialog-scope 仍应拦截主树其它节点"
        );

        set_modal(&mut tree, "dialog", false);
        relayout(&mut tree);
        assert_eq!(tree.active_focus_scope(), Some("panel"));
        assert!(
            tree.set_focus(Some("inner-b".to_string())).is_ok(),
            "Modal 关闭后外层显式作用域应重新生效"
        );
        assert_eq!(
            tree.set_focus(Some("outside-a".to_string())),
            Err(FocusError::Vetoed)
        );
    }

    #[test]
    fn replace_root_preserves_scope_by_stable_root_id_and_drops_missing_scope() {
        let mut tree = scoped_tree();
        assert!(tree.set_focus(Some("outside-a".to_string())).is_ok());
        assert!(tree.push_focus_scope("panel", "panel"));
        assert!(tree.set_focus(Some("inner-b".to_string())).is_ok());

        let replacement = ScopeNode::new(
            "root",
            false,
            false,
            vec![
                Box::new(ScopeNode::new(
                    "panel",
                    false,
                    false,
                    vec![
                        leaf("inner-a"),
                        Box::new(ScopeNode::new(
                            "group",
                            false,
                            false,
                            vec![leaf("deep-a"), leaf("deep-b")],
                        )),
                        leaf("inner-b"),
                    ],
                )),
                leaf("outside-b"),
            ],
        );
        assert!(tree.replace_root(Box::new(replacement)));
        assert_eq!(tree.active_focus_scope(), Some("panel"));
        assert_eq!(
            tree.focus_scopes[0].root,
            vec![0],
            "整树替换后应按稳定 root_id 重新解析作用域路径"
        );
        assert_eq!(tree.focus(), Some("inner-b"));
        assert_eq!(
            tree.set_focus(Some("outside-b".to_string())),
            Err(FocusError::Vetoed)
        );
        relayout(&mut tree);
        assert_eq!(tree.active_focus_scope(), Some("panel"));
        assert_eq!(tree.focus(), Some("inner-b"));

        let missing = ScopeNode::new("root", false, false, vec![leaf("outside-b")]);
        assert!(!tree.replace_root(Box::new(missing)));
        assert_eq!(tree.active_focus_scope(), None);
        assert_eq!(tree.focus_scope_depth(), 0);
        assert_eq!(tree.focus(), None);
        assert!(tree.set_focus(Some("outside-b".to_string())).is_ok());
    }

    #[test]
    fn focus_scope_without_focusable_nodes_clears_and_restores_focus() {
        let root = ScopeNode::new(
            "root",
            false,
            false,
            vec![
                leaf("outside-a"),
                Box::new(ScopeNode::new(
                    "empty",
                    false,
                    false,
                    vec![Box::new(ScopeNode::new(
                        "empty-child",
                        false,
                        false,
                        Vec::new(),
                    ))],
                )),
            ],
        );
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(320.0, 200.0), &Metrics);
        assert!(tree.set_focus(Some("outside-a".to_string())).is_ok());

        assert!(tree.push_focus_scope("empty", "empty"));
        assert_eq!(tree.active_focus_scope(), Some("empty"));
        assert_eq!(tree.focus(), None);
        assert!(focus_order_ids(&tree).is_empty());
        assert_eq!(
            tree.set_focus(Some("outside-a".to_string())),
            Err(FocusError::Vetoed)
        );
        assert_eq!(
            tree.set_focus(Some("empty-child".to_string())),
            Err(FocusError::NotFocusable)
        );

        assert_eq!(tree.pop_focus_scope(), Some("empty".to_string()));
        assert_eq!(tree.active_focus_scope(), None);
        assert_eq!(tree.focus(), Some("outside-a"));
    }
}

#[cfg(test)]
mod drag_drop_tests {
    use super::*;
    use crate::event::{
        DragPayload, DropTarget, EventResult, Key, Modifiers, MouseButton, UiEvent,
    };
    use crate::layout::LayoutCache;
    use crate::widget::{EventCtx, RenderCtx, Visibility};
    use crate::Constraints;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    struct Mono;

    impl TextMetrics for Mono {
        fn measure_text(&self, text: &str, _style: &crate::TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn line_height(&self, _style: &crate::TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    type Log = Rc<RefCell<Vec<String>>>;

    fn push(log: &Log, entry: impl Into<String>) {
        log.borrow_mut().push(entry.into());
    }

    /// 拖拽源：按下即捕获指针，第一次移动时发起会话。
    struct SourceNode {
        id: &'static str,
        rect: Rect,
        kind: &'static str,
        value: u32,
        started: Rc<Cell<bool>>,
        log: Log,
    }

    impl Widget for SourceNode {
        fn id(&self) -> &str {
            self.id
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(self.rect.w, self.rect.h))
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            if rect.w > 0.0 && rect.h > 0.0 {
                self.rect = rect;
            }
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
            match event {
                UiEvent::MouseDown { pos, .. } if self.rect.contains(*pos) => {
                    push(&self.log, "source:down");
                    ctx.set_pointer_capture(self.id);
                    EventResult::Handled
                }
                UiEvent::MouseMove { .. } => {
                    push(&self.log, "source:move");
                    if !self.started.replace(true) {
                        ctx.begin_drag(DragPayload::new(self.kind, self.value));
                    }
                    EventResult::Handled
                }
                UiEvent::MouseUp { .. } => {
                    push(&self.log, "source:up");
                    EventResult::Handled
                }
                UiEvent::DragStart { .. } => {
                    push(&self.log, "source:start");
                    EventResult::Handled
                }
                UiEvent::DragMove { .. } => {
                    push(&self.log, "source:drag-move");
                    EventResult::Handled
                }
                UiEvent::DragEnd { dropped, .. } => {
                    push(
                        &self.log,
                        if *dropped {
                            "source:end:dropped"
                        } else {
                            "source:end:cancelled"
                        },
                    );
                    EventResult::Handled
                }
                _ => EventResult::Ignored,
            }
        }

        fn pointer_capture_lost(&mut self) {
            push(&self.log, "source:lost");
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    /// 容器兼放置目标：`accepts = None` 时只当容器。
    struct DropNode {
        id: &'static str,
        rect: Rect,
        kids: Vec<Box<dyn Widget>>,
        rects: Vec<(&'static str, Rect)>,
        accepts: Option<&'static str>,
        accept_drop: bool,
        visibility: Visibility,
        child_clip: Option<Rect>,
        disabled: Rc<Cell<bool>>,
        log: Log,
    }

    impl DropNode {
        fn root(log: &Log, kids: Vec<Box<dyn Widget>>, rects: Vec<(&'static str, Rect)>) -> Self {
            Self {
                id: "root",
                rect: Rect::ZERO,
                kids,
                rects,
                accepts: None,
                accept_drop: true,
                visibility: Visibility::Visible,
                child_clip: None,
                disabled: Rc::new(Cell::new(false)),
                log: Rc::clone(log),
            }
        }

        fn target(id: &'static str, rect: Rect, accepts: &'static str, log: &Log) -> Self {
            Self {
                id,
                rect,
                kids: Vec::new(),
                rects: Vec::new(),
                accepts: Some(accepts),
                accept_drop: true,
                visibility: Visibility::Visible,
                child_clip: None,
                disabled: Rc::new(Cell::new(false)),
                log: Rc::clone(log),
            }
        }

        fn hidden_target(id: &'static str, rect: Rect, accepts: &'static str, log: &Log) -> Self {
            Self {
                visibility: Visibility::Hidden,
                ..Self::target(id, rect, accepts, log)
            }
        }

        fn container(
            id: &'static str,
            rect: Rect,
            accepts: Option<&'static str>,
            kids: Vec<Box<dyn Widget>>,
            rects: Vec<(&'static str, Rect)>,
            log: &Log,
        ) -> Self {
            Self {
                id,
                rect,
                kids,
                rects,
                accepts,
                accept_drop: true,
                visibility: Visibility::Visible,
                child_clip: None,
                disabled: Rc::new(Cell::new(false)),
                log: Rc::clone(log),
            }
        }

        fn with_child_clip(mut self, clip: Rect) -> Self {
            self.child_clip = Some(clip);
            self
        }
    }

    impl Widget for DropNode {
        fn id(&self) -> &str {
            self.id
        }

        fn visibility(&self) -> Visibility {
            self.visibility
        }

        fn is_disabled(&self) -> bool {
            self.disabled.get()
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(200.0, 120.0))
        }

        fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
            self.rect = rect;
            for kid in &mut self.kids {
                if let Some((_, target)) = self.rects.iter().find(|(id, _)| *id == kid.id()) {
                    kid.arrange(*target, metrics, cache);
                }
            }
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn children(&self) -> &[Box<dyn Widget>] {
            &self.kids
        }

        fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
            Some(&mut self.kids)
        }

        fn children_clip(&self, _cell_rect: Rect) -> Option<Rect> {
            self.child_clip
        }

        fn drop_target(&self) -> Option<DropTarget> {
            self.accepts.map(DropTarget::accepting)
        }

        fn event(&mut self, _ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
            match event {
                UiEvent::DragEnter { payload, .. } => {
                    push(&self.log, format!("{}:enter:{}", self.id, payload.kind));
                    EventResult::Handled
                }
                UiEvent::DragOver { .. } => {
                    push(&self.log, format!("{}:over", self.id));
                    EventResult::Handled
                }
                UiEvent::DragLeave { .. } => {
                    push(&self.log, format!("{}:leave", self.id));
                    EventResult::Handled
                }
                UiEvent::Drop { payload, .. } => {
                    assert_eq!(
                        payload.downcast_ref::<u32>(),
                        Some(&7),
                        "载荷本体必须原样送达目标"
                    );
                    push(&self.log, format!("{}:drop", self.id));
                    if self.accept_drop {
                        EventResult::Handled
                    } else {
                        EventResult::Ignored
                    }
                }
                _ => EventResult::Ignored,
            }
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    fn source(rect: Rect, log: &Log) -> (Box<dyn Widget>, Rc<Cell<bool>>) {
        let started = Rc::new(Cell::new(false));
        (
            Box::new(SourceNode {
                id: "source",
                rect,
                kind: "item",
                value: 7,
                started: Rc::clone(&started),
                log: Rc::clone(log),
            }),
            started,
        )
    }

    fn mouse_down(pos: Pos) -> UiEvent {
        UiEvent::MouseDown {
            pos,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
        }
    }

    fn mouse_move(pos: Pos) -> UiEvent {
        UiEvent::MouseMove { pos }
    }

    fn mouse_up(pos: Pos) -> UiEvent {
        UiEvent::MouseUp {
            pos,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
        }
    }

    fn entries(log: &Log) -> Vec<String> {
        log.borrow().clone()
    }

    #[test]
    fn drag_session_delivers_drop_to_accepting_target() {
        let log: Log = Rc::new(RefCell::new(Vec::new()));
        let (source, started) = source(Rect::new(0.0, 0.0, 40.0, 40.0), &log);
        let root = DropNode::root(
            &log,
            vec![
                source,
                Box::new(DropNode::target(
                    "target",
                    Rect::new(100.0, 0.0, 60.0, 40.0),
                    "item",
                    &log,
                )),
            ],
            vec![
                ("source", Rect::new(0.0, 0.0, 40.0, 40.0)),
                ("target", Rect::new(100.0, 0.0, 60.0, 40.0)),
            ],
        );
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(200.0, 120.0), &Mono);

        tree.dispatch(&mouse_down(Pos::new(10.0, 10.0)));
        assert_eq!(
            tree.primary_capture().map(|cap| cap.target.as_str()),
            Some("source")
        );
        assert!(!tree.drag_active(), "仅按下不应建立拖放会话");

        tree.dispatch(&mouse_move(Pos::new(20.0, 20.0)));
        assert!(started.get());
        assert!(tree.drag_active());

        tree.dispatch(&mouse_move(Pos::new(120.0, 10.0)));
        assert_eq!(
            tree.drag.as_ref().and_then(|drag| drag.target.as_deref()),
            Some("target")
        );

        tree.dispatch(&mouse_up(Pos::new(120.0, 10.0)));
        assert!(!tree.drag_active(), "抬起后会话必须结束");
        assert!(tree.primary_capture().is_none(), "会话结束必须释放捕获");

        let log = entries(&log);
        assert_eq!(
            log,
            vec![
                "source:down",
                "source:move",
                "source:start",
                "source:drag-move",
                "target:enter:item",
                "target:over",
                "target:drop",
                "target:leave",
                "source:end:dropped",
            ]
        );
    }

    #[test]
    fn replace_root_cancels_drag_when_source_disappears() {
        let log: Log = Rc::new(RefCell::new(Vec::new()));
        let (source, _) = source(Rect::new(0.0, 0.0, 40.0, 40.0), &log);
        let root = DropNode::root(
            &log,
            vec![
                source,
                Box::new(DropNode::target(
                    "target",
                    Rect::new(100.0, 0.0, 60.0, 40.0),
                    "item",
                    &log,
                )),
            ],
            vec![
                ("source", Rect::new(0.0, 0.0, 40.0, 40.0)),
                ("target", Rect::new(100.0, 0.0, 60.0, 40.0)),
            ],
        );
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(200.0, 120.0), &Mono);
        tree.dispatch(&mouse_down(Pos::new(10.0, 10.0)));
        tree.dispatch(&mouse_move(Pos::new(20.0, 20.0)));
        tree.dispatch(&mouse_move(Pos::new(120.0, 10.0)));
        assert!(tree.drag_active());
        assert_eq!(
            tree.drag.as_ref().and_then(|drag| drag.target.as_deref()),
            Some("target")
        );

        let replacement = DropNode::root(
            &log,
            vec![Box::new(DropNode::target(
                "target",
                Rect::new(100.0, 0.0, 60.0, 40.0),
                "item",
                &log,
            ))],
            vec![("target", Rect::new(100.0, 0.0, 60.0, 40.0))],
        );
        log.borrow_mut().clear();
        assert!(!tree.replace_root(Box::new(replacement)));
        assert!(!tree.drag_active());
        assert!(tree.primary_capture().is_none());
        assert!(tree.pointer_button.is_none());
        assert_eq!(
            entries(&log),
            vec!["target:leave", "source:end:cancelled", "source:lost"],
            "源卸载时必须按 DragLeave → DragEnd → capture lost 收尾"
        );

        log.borrow_mut().clear();
        tree.layout(Size::new(200.0, 120.0), &Mono);
        tree.dispatch(&mouse_up(Pos::new(120.0, 10.0)));
        assert!(entries(&log).is_empty(), "取消后的松手不得投递 Drop");
    }

    #[test]
    fn replace_root_cancels_drag_when_target_disappears() {
        let log: Log = Rc::new(RefCell::new(Vec::new()));
        let (initial_source, _) = source(Rect::new(0.0, 0.0, 40.0, 40.0), &log);
        let root = DropNode::root(
            &log,
            vec![
                initial_source,
                Box::new(DropNode::target(
                    "target",
                    Rect::new(100.0, 0.0, 60.0, 40.0),
                    "item",
                    &log,
                )),
            ],
            vec![
                ("source", Rect::new(0.0, 0.0, 40.0, 40.0)),
                ("target", Rect::new(100.0, 0.0, 60.0, 40.0)),
            ],
        );
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(200.0, 120.0), &Mono);
        tree.dispatch(&mouse_down(Pos::new(10.0, 10.0)));
        tree.dispatch(&mouse_move(Pos::new(20.0, 20.0)));
        tree.dispatch(&mouse_move(Pos::new(120.0, 10.0)));
        assert!(tree.drag_active());

        let (replacement_source, _) = source(Rect::new(0.0, 0.0, 40.0, 40.0), &log);
        let replacement = DropNode::root(
            &log,
            vec![replacement_source],
            vec![("source", Rect::new(0.0, 0.0, 40.0, 40.0))],
        );
        log.borrow_mut().clear();
        assert!(!tree.replace_root(Box::new(replacement)));
        assert!(!tree.drag_active());
        assert_eq!(
            tree.primary_capture().map(|cap| cap.target.as_str()),
            Some("source"),
            "源仍存在时指针捕获仍按稳定 id 迁移"
        );
        assert_eq!(
            entries(&log),
            vec!["target:leave", "source:end:cancelled"],
            "目标卸载时必须向旧目标与旧源结束会话"
        );

        log.borrow_mut().clear();
        tree.layout(Size::new(200.0, 120.0), &Mono);
        tree.dispatch(&mouse_up(Pos::new(120.0, 10.0)));
        assert_eq!(entries(&log), vec!["source:up"]);
        assert!(tree.primary_capture().is_none());
    }

    #[test]
    fn drag_ignores_target_with_wrong_payload_kind() {
        let log: Log = Rc::new(RefCell::new(Vec::new()));
        let (source, _) = source(Rect::new(0.0, 0.0, 40.0, 40.0), &log);
        let root = DropNode::root(
            &log,
            vec![
                source,
                Box::new(DropNode::target(
                    "target",
                    Rect::new(100.0, 0.0, 60.0, 40.0),
                    "other",
                    &log,
                )),
            ],
            vec![
                ("source", Rect::new(0.0, 0.0, 40.0, 40.0)),
                ("target", Rect::new(100.0, 0.0, 60.0, 40.0)),
            ],
        );
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(200.0, 120.0), &Mono);

        tree.dispatch(&mouse_down(Pos::new(10.0, 10.0)));
        tree.dispatch(&mouse_move(Pos::new(20.0, 20.0)));
        tree.dispatch(&mouse_move(Pos::new(120.0, 10.0)));
        assert!(tree.drag.as_ref().is_some_and(|drag| drag.target.is_none()));
        tree.dispatch(&mouse_up(Pos::new(120.0, 10.0)));

        let log = entries(&log);
        assert!(
            log.iter().all(|entry| !entry.starts_with("target:")),
            "类型不匹配的目标不应收到任何拖放事件：{log:?}"
        );
        assert_eq!(log.last().map(String::as_str), Some("source:end:cancelled"));
    }

    #[test]
    fn drag_bubbles_past_disabled_target_to_enabled_ancestor() {
        let log: Log = Rc::new(RefCell::new(Vec::new()));
        let (source, _) = source(Rect::new(10.0, 10.0, 40.0, 40.0), &log);
        let mut inner = DropNode::target("inner", Rect::new(100.0, 10.0, 60.0, 40.0), "item", &log);
        inner.disabled = Rc::new(Cell::new(true));
        let outer = DropNode::container(
            "outer",
            Rect::new(90.0, 0.0, 90.0, 60.0),
            Some("item"),
            vec![Box::new(inner)],
            vec![("inner", Rect::new(100.0, 10.0, 60.0, 40.0))],
            &log,
        );
        let root = DropNode::root(
            &log,
            vec![source, Box::new(outer)],
            vec![
                ("source", Rect::new(10.0, 10.0, 40.0, 40.0)),
                ("outer", Rect::new(90.0, 0.0, 90.0, 60.0)),
            ],
        );
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(200.0, 120.0), &Mono);

        tree.dispatch(&mouse_down(Pos::new(20.0, 20.0)));
        tree.dispatch(&mouse_move(Pos::new(25.0, 25.0)));
        tree.dispatch(&mouse_move(Pos::new(120.0, 20.0)));
        tree.dispatch(&mouse_up(Pos::new(120.0, 20.0)));

        let log = entries(&log);
        assert!(
            log.iter().all(|entry| !entry.starts_with("inner:")),
            "禁用目标必须被跳过：{log:?}"
        );
        assert!(log.iter().any(|entry| entry == "outer:enter:item"));
        assert!(log.iter().any(|entry| entry == "outer:drop"));
        assert_eq!(log.last().map(String::as_str), Some("source:end:dropped"));
    }

    #[test]
    fn drag_rejected_drop_reports_cancelled_to_source() {
        let log: Log = Rc::new(RefCell::new(Vec::new()));
        let (source, _) = source(Rect::new(0.0, 0.0, 40.0, 40.0), &log);
        let mut target =
            DropNode::target("target", Rect::new(100.0, 0.0, 60.0, 40.0), "item", &log);
        target.accept_drop = false;
        let root = DropNode::root(
            &log,
            vec![source, Box::new(target)],
            vec![
                ("source", Rect::new(0.0, 0.0, 40.0, 40.0)),
                ("target", Rect::new(100.0, 0.0, 60.0, 40.0)),
            ],
        );
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(200.0, 120.0), &Mono);

        tree.dispatch(&mouse_down(Pos::new(10.0, 10.0)));
        tree.dispatch(&mouse_move(Pos::new(20.0, 20.0)));
        tree.dispatch(&mouse_move(Pos::new(120.0, 10.0)));
        tree.dispatch(&mouse_up(Pos::new(120.0, 10.0)));

        let log = entries(&log);
        assert!(log.iter().any(|entry| entry == "target:drop"));
        assert_eq!(
            log.last().map(String::as_str),
            Some("source:end:cancelled"),
            "业务拒绝放置时源必须回滚"
        );
        assert!(tree.primary_capture().is_none());
    }

    #[test]
    fn escape_cancels_drag_and_keeps_pointer_capture() {
        let log: Log = Rc::new(RefCell::new(Vec::new()));
        let (source, _) = source(Rect::new(0.0, 0.0, 40.0, 40.0), &log);
        let root = DropNode::root(
            &log,
            vec![
                source,
                Box::new(DropNode::target(
                    "target",
                    Rect::new(100.0, 0.0, 60.0, 40.0),
                    "item",
                    &log,
                )),
            ],
            vec![
                ("source", Rect::new(0.0, 0.0, 40.0, 40.0)),
                ("target", Rect::new(100.0, 0.0, 60.0, 40.0)),
            ],
        );
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(200.0, 120.0), &Mono);

        tree.dispatch(&mouse_down(Pos::new(10.0, 10.0)));
        tree.dispatch(&mouse_move(Pos::new(20.0, 20.0)));
        tree.dispatch(&mouse_move(Pos::new(120.0, 10.0)));

        assert_eq!(
            tree.dispatch(&UiEvent::Key {
                key: Key::Escape,
                modifiers: Modifiers::default(),
            }),
            EventResult::Handled
        );
        assert!(!tree.drag_active());
        assert!(
            tree.primary_capture().is_some(),
            "Esc 只结束会话，指针仍按着时不能释放捕获"
        );

        tree.dispatch(&mouse_up(Pos::new(120.0, 10.0)));
        let log = entries(&log);
        assert!(log.iter().any(|entry| entry == "target:leave"));
        assert_eq!(log.last().map(String::as_str), Some("source:up"));
        assert!(
            log.iter().all(|entry| entry != "source:end:dropped"),
            "取消的手势不得报告成功放置"
        );
    }

    #[test]
    fn pointer_cancel_ends_drag_and_clears_capture() {
        let log: Log = Rc::new(RefCell::new(Vec::new()));
        let (source, _) = source(Rect::new(0.0, 0.0, 40.0, 40.0), &log);
        let root = DropNode::root(
            &log,
            vec![
                source,
                Box::new(DropNode::target(
                    "target",
                    Rect::new(100.0, 0.0, 60.0, 40.0),
                    "item",
                    &log,
                )),
            ],
            vec![
                ("source", Rect::new(0.0, 0.0, 40.0, 40.0)),
                ("target", Rect::new(100.0, 0.0, 60.0, 40.0)),
            ],
        );
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(200.0, 120.0), &Mono);

        tree.dispatch(&mouse_down(Pos::new(10.0, 10.0)));
        tree.dispatch(&mouse_move(Pos::new(20.0, 20.0)));
        tree.dispatch(&mouse_move(Pos::new(120.0, 10.0)));

        tree.dispatch(&UiEvent::PointerCancel {
            pointer: PointerId::MOUSE,
            kind: PointerKind::Mouse,
            pos: Pos::new(120.0, 10.0),
        });
        assert!(!tree.drag_active());
        assert!(tree.primary_capture().is_none());
        assert!(tree.pointer_button.is_none());

        let log = entries(&log);
        assert!(log.iter().any(|entry| entry == "target:leave"));
        assert!(log.iter().any(|entry| entry == "source:end:cancelled"));
        assert!(log.iter().any(|entry| entry == "source:lost"));
        assert!(log.iter().all(|entry| entry != "target:drop"));
    }

    #[test]
    fn drag_start_negotiates_target_under_initial_pointer() {
        let log: Log = Rc::new(RefCell::new(Vec::new()));
        let (source, _) = source(Rect::new(10.0, 10.0, 40.0, 40.0), &log);
        let container = DropNode::container(
            "container",
            Rect::new(0.0, 0.0, 200.0, 120.0),
            Some("item"),
            vec![source],
            vec![("source", Rect::new(10.0, 10.0, 40.0, 40.0))],
            &log,
        );
        let root = DropNode::root(
            &log,
            vec![Box::new(container)],
            vec![("container", Rect::new(0.0, 0.0, 200.0, 120.0))],
        );
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(200.0, 120.0), &Mono);

        tree.dispatch(&mouse_down(Pos::new(20.0, 20.0)));
        // 只在源控件内部移动：起点就落在接受载荷的祖先上，必须立刻协商。
        tree.dispatch(&mouse_move(Pos::new(25.0, 25.0)));

        let log = entries(&log);
        assert_eq!(
            log,
            vec![
                "source:down",
                "source:move",
                "source:start",
                "container:enter:item",
                "container:over",
            ],
            "会话建立时必须立即对当前指针下的目标派发 Enter/Over"
        );
        assert_eq!(
            tree.drag.as_ref().and_then(|drag| drag.target.as_deref()),
            Some("container")
        );
    }

    #[test]
    fn hidden_drop_target_receives_no_enter_over_or_drop() {
        let log: Log = Rc::new(RefCell::new(Vec::new()));
        let (source, started) = source(Rect::new(0.0, 0.0, 40.0, 40.0), &log);
        let hidden_rect = Rect::new(80.0, 0.0, 60.0, 40.0);
        let visible_rect = Rect::new(160.0, 0.0, 40.0, 40.0);
        let root = DropNode::root(
            &log,
            vec![
                source,
                Box::new(DropNode::hidden_target("hidden", hidden_rect, "item", &log)),
                Box::new(DropNode::target("visible", visible_rect, "item", &log)),
            ],
            vec![
                ("source", Rect::new(0.0, 0.0, 40.0, 40.0)),
                ("hidden", hidden_rect),
                ("visible", visible_rect),
            ],
        );
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(220.0, 120.0), &Mono);

        tree.dispatch(&mouse_down(Pos::new(10.0, 10.0)));
        tree.dispatch(&mouse_move(Pos::new(20.0, 20.0)));
        tree.dispatch(&mouse_move(Pos::new(100.0, 10.0)));
        assert!(
            tree.drag
                .as_ref()
                .and_then(|drag| drag.target.as_deref())
                .is_none(),
            "隐藏目标不得参与 DragEnter，尽管其布局矩形覆盖该位置"
        );

        tree.dispatch(&mouse_up(Pos::new(100.0, 10.0)));
        assert!(!tree.drag_active());
        assert!(log
            .borrow()
            .iter()
            .all(|entry| !entry.starts_with("hidden:")));

        started.set(false);
        tree.dispatch(&mouse_down(Pos::new(10.0, 10.0)));
        tree.dispatch(&mouse_move(Pos::new(20.0, 20.0)));
        tree.dispatch(&mouse_move(Pos::new(100.0, 10.0)));
        tree.dispatch(&mouse_up(Pos::new(100.0, 10.0)));
        assert!(
            log.borrow()
                .iter()
                .all(|entry| !entry.starts_with("hidden:")),
            "在隐藏目标上抬起不得投递 Drop"
        );

        started.set(false);
        tree.dispatch(&mouse_down(Pos::new(10.0, 10.0)));
        tree.dispatch(&mouse_move(Pos::new(20.0, 20.0)));
        tree.dispatch(&mouse_move(Pos::new(180.0, 10.0)));
        tree.dispatch(&mouse_up(Pos::new(180.0, 10.0)));
        assert!(log.borrow().iter().any(|entry| entry == "visible:drop"));
        assert!(log
            .borrow()
            .iter()
            .all(|entry| !entry.starts_with("hidden:")));
    }

    #[test]
    fn popup_drop_target_outside_children_clip_is_ignored() {
        let log: Log = Rc::new(RefCell::new(Vec::new()));
        let root = DropNode::root(&log, Vec::new(), Vec::new());
        let clipped_rect = Rect::new(20.0, 60.0, 60.0, 30.0);
        let popup_root = DropNode::container(
            "popup-root",
            Rect::ZERO,
            None,
            vec![Box::new(DropNode::target(
                "clipped-drop",
                clipped_rect,
                "item",
                &log,
            ))],
            vec![("clipped-drop", clipped_rect)],
            &log,
        )
        .with_child_clip(Rect::new(0.0, 0.0, 400.0, 70.0));

        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(400.0, 300.0), &Mono);
        assert!(tree.open_popup(Box::new(popup_root), Rect::new(10.0, 10.0, 120.0, 40.0)));
        tree.layout(Size::new(400.0, 300.0), &Mono);
        assert_eq!(
            tree.popup_rect("popup-root"),
            Some(Rect::new(10.0, 50.0, 200.0, 120.0))
        );

        let payload = DragPayload::new("item", 7u32);
        assert_eq!(
            tree.drop_target_at(Pos::new(40.0, 80.0), &payload),
            None,
            "被 children_clip 裁掉的浮层节点不得成为拖放目标"
        );
        assert_eq!(
            tree.drop_target_at(Pos::new(40.0, 65.0), &payload)
                .as_deref(),
            Some("clipped-drop")
        );
    }

    #[test]
    fn modal_popup_drop_target_is_reachable_only_inside_modal() {
        let log: Log = Rc::new(RefCell::new(Vec::new()));
        let source_rect = Rect::new(210.0, 160.0, 30.0, 24.0);
        let background_rect = Rect::new(60.0, 20.0, 60.0, 40.0);
        let modal_target_rect = Rect::new(270.0, 170.0, 60.0, 40.0);
        let (source, _started) = source(source_rect, &log);
        let root = DropNode::root(
            &log,
            vec![Box::new(DropNode::target(
                "background-target",
                background_rect,
                "item",
                &log,
            ))],
            vec![("background-target", background_rect)],
        );
        let modal_root = DropNode::container(
            "modal-root",
            Rect::ZERO,
            None,
            vec![
                source,
                Box::new(DropNode::target(
                    "modal-target",
                    modal_target_rect,
                    "item",
                    &log,
                )),
            ],
            vec![("source", source_rect), ("modal-target", modal_target_rect)],
            &log,
        );
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(400.0, 300.0), &Mono);
        assert!(tree.open_modal_popup(Box::new(modal_root), Rect::new(200.0, 150.0, 0.0, 0.0)));
        tree.layout(Size::new(400.0, 300.0), &Mono);
        let popup_rect = tree
            .popup_rect("modal-root")
            .expect("modal popup rect after layout");
        assert_eq!(popup_rect, Rect::new(200.0, 150.0, 200.0, 120.0));
        assert!(popup_rect.contains(Pos::new(220.0, 170.0)));
        assert!(popup_rect.contains(Pos::new(290.0, 180.0)));
        assert!(!popup_rect.contains(Pos::new(80.0, 30.0)));

        tree.dispatch(&mouse_down(Pos::new(220.0, 170.0)));
        tree.dispatch(&mouse_move(Pos::new(225.0, 175.0)));
        assert!(tree.drag_active());

        tree.dispatch(&mouse_move(Pos::new(80.0, 30.0)));
        assert!(
            tree.drag.as_ref().is_some_and(|drag| drag.target.is_none()),
            "模态矩形外的主树目标不得成为拖放命中"
        );
        assert!(
            log.borrow()
                .iter()
                .all(|entry| !entry.starts_with("background-target:")),
            "模态外的背景 DropTarget 不得收到任何拖放事件"
        );

        tree.dispatch(&mouse_move(Pos::new(290.0, 180.0)));
        assert_eq!(
            tree.drag.as_ref().and_then(|drag| drag.target.as_deref()),
            Some("modal-target")
        );
        tree.dispatch(&mouse_up(Pos::new(290.0, 180.0)));
        assert!(!tree.drag_active());
        assert!(tree.primary_capture().is_none());

        let log = entries(&log);
        assert!(log.iter().any(|entry| entry == "modal-target:enter:item"));
        assert!(log.iter().any(|entry| entry == "modal-target:over"));
        assert!(log.iter().any(|entry| entry == "modal-target:drop"));
        assert!(log.iter().any(|entry| entry == "source:end:dropped"));
        assert!(
            log.iter()
                .all(|entry| !entry.starts_with("background-target:")),
            "模态内的捕获源不得落到底层目标：{log:?}"
        );
    }
}

#[cfg(test)]
mod visibility_tests {
    use super::*;
    use crate::event::{DropTarget, Modifiers, MouseButton, UiEvent};
    use crate::json::Json;
    use crate::layout::{Flex, LayoutCache};
    use crate::query::Query;
    use crate::widget::{EventCtx, FlexItem, RenderCtx, Semantics, Visibility, Widget};
    use crate::{Align, Color, Constraints};
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    struct ProbeCtx {
        size: Size,
    }

    impl ProbeCtx {
        fn new(w: f32, h: f32) -> Self {
            Self {
                size: Size::new(w, h),
            }
        }
    }

    impl TextMetrics for ProbeCtx {
        fn measure_text(&self, text: &str, _style: &crate::TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn line_height(&self, _style: &crate::TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    impl RenderCtx for ProbeCtx {
        fn size(&self) -> Size {
            self.size
        }

        fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

        fn draw_text(&mut self, origin: Pos, _text: &str, _style: &crate::TextStyle) -> f32 {
            origin.x
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}
    }

    #[derive(Default)]
    struct ProbeLogs {
        renders: RefCell<Vec<&'static str>>,
        events: RefCell<Vec<String>>,
    }

    struct ProbeHandle {
        visibility: Rc<Cell<Visibility>>,
    }

    impl ProbeHandle {
        fn set_visibility(&self, visibility: Visibility) {
            self.visibility.set(visibility);
        }
    }

    #[derive(Clone, Copy, Default)]
    struct ProbeOptions {
        focusable: bool,
        wants_tick: bool,
        relayout_on_tick: bool,
        capture_on_down: bool,
        hide_on_action: Option<&'static str>,
        drop_kind: Option<&'static str>,
    }

    struct VisibilityProbe {
        id: &'static str,
        size: Size,
        rect: Rect,
        kids: Vec<Box<dyn Widget>>,
        visibility: Rc<Cell<Visibility>>,
        focusable: bool,
        wants_tick: Cell<bool>,
        relayout_on_tick: bool,
        capture_on_down: bool,
        hide_on_action: Option<&'static str>,
        drop_kind: Option<&'static str>,
        logs: Rc<ProbeLogs>,
    }

    impl VisibilityProbe {
        fn make(
            id: &'static str,
            size: Size,
            visibility: Visibility,
            kids: Vec<Box<dyn Widget>>,
            options: ProbeOptions,
            logs: &Rc<ProbeLogs>,
        ) -> (Box<dyn Widget>, ProbeHandle) {
            let visibility = Rc::new(Cell::new(visibility));
            (
                Box::new(Self {
                    id,
                    size,
                    rect: Rect::ZERO,
                    kids,
                    visibility: Rc::clone(&visibility),
                    focusable: options.focusable,
                    wants_tick: Cell::new(options.wants_tick),
                    relayout_on_tick: options.relayout_on_tick,
                    capture_on_down: options.capture_on_down,
                    hide_on_action: options.hide_on_action,
                    drop_kind: options.drop_kind,
                    logs: Rc::clone(logs),
                }),
                ProbeHandle { visibility },
            )
        }

        fn record_event(&self, label: impl Into<String>) {
            let label: String = label.into();
            self.logs
                .events
                .borrow_mut()
                .push(format!("{}:{}", self.id, label));
        }
    }

    impl Widget for VisibilityProbe {
        fn id(&self) -> &str {
            self.id
        }

        fn visibility(&self) -> Visibility {
            self.visibility.get()
        }

        fn flex(&self) -> FlexItem {
            FlexItem::fixed(self.size.w, self.size.h)
        }

        fn focusable(&self) -> bool {
            self.focusable
        }

        fn wants_tick(&self) -> bool {
            self.wants_tick.get()
        }

        fn drop_target(&self) -> Option<DropTarget> {
            self.drop_kind.map(DropTarget::accepting)
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(self.size)
        }

        fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
            self.rect = rect;
            for child in &mut self.kids {
                child.arrange(rect, metrics, cache);
            }
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn children(&self) -> &[Box<dyn Widget>] {
            &self.kids
        }

        fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
            Some(&mut self.kids)
        }

        fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
            Some(self)
        }

        fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
            match event {
                UiEvent::Focus(true) => self.record_event("focus:true"),
                UiEvent::Focus(false) => self.record_event("focus:false"),
                UiEvent::Tick => self.record_event("tick"),
                UiEvent::MouseDown { .. } => self.record_event("down"),
                UiEvent::Action { name, .. } => self.record_event(format!("action:{name}")),
                _ => self.record_event("other"),
            }
            match event {
                UiEvent::MouseDown { .. } if self.capture_on_down => {
                    ctx.set_pointer_capture(self.id.to_string());
                    EventResult::Handled
                }
                UiEvent::Action { name, .. } if self.hide_on_action == Some(name.as_str()) => {
                    self.visibility.set(Visibility::Hidden);
                    EventResult::Relayout
                }
                UiEvent::Action { .. } => EventResult::Handled,
                UiEvent::Tick if self.wants_tick.get() => {
                    if self.relayout_on_tick {
                        self.wants_tick.set(false);
                        EventResult::Relayout
                    } else {
                        EventResult::Redraw
                    }
                }
                UiEvent::DragEnter { .. }
                | UiEvent::DragOver { .. }
                | UiEvent::DragLeave { .. }
                | UiEvent::Drop { .. }
                    if self.drop_kind.is_some() =>
                {
                    EventResult::Handled
                }
                _ => EventResult::Ignored,
            }
        }

        fn pointer_capture_lost(&mut self) {
            self.record_event("capture_lost");
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {
            self.logs.renders.borrow_mut().push(self.id);
        }

        fn semantics(&self) -> Semantics {
            Semantics::default().label(self.id).exposed(true)
        }
    }

    fn render_once(tree: &mut UiTree) {
        let mut ctx = ProbeCtx::new(200.0, 60.0);
        tree.render(&mut ctx);
    }

    fn snapshot_has(info: &NodeInfo, id: &str) -> bool {
        info.id == id || info.children.iter().any(|child| snapshot_has(child, id))
    }

    fn snapshot_json_has_id(value: &Json, id: &str) -> bool {
        if value.get("id").and_then(Json::as_str) == Some(id) {
            return true;
        }
        match value.get("children") {
            Some(Json::Arr(children)) => {
                children.iter().any(|child| snapshot_json_has_id(child, id))
            }
            _ => false,
        }
    }

    fn action(name: &str) -> UiEvent {
        UiEvent::Action {
            name: name.to_string(),
            args: Json::obj(),
        }
    }

    #[test]
    fn hidden_child_preserves_layout_slot_and_is_excluded_from_all_surfaces() {
        let logs = Rc::new(ProbeLogs::default());
        let opts = ProbeOptions {
            focusable: true,
            wants_tick: true,
            ..ProbeOptions::default()
        };
        let (first, _) = VisibilityProbe::make(
            "first",
            Size::new(40.0, 20.0),
            Visibility::Visible,
            Vec::new(),
            opts,
            &logs,
        );
        let (hidden, hidden_handle) = VisibilityProbe::make(
            "hidden",
            Size::new(40.0, 20.0),
            Visibility::Hidden,
            Vec::new(),
            opts,
            &logs,
        );
        let (third, _) = VisibilityProbe::make(
            "third",
            Size::new(40.0, 20.0),
            Visibility::Visible,
            Vec::new(),
            opts,
            &logs,
        );
        let root = Flex::row("root")
            .align(Align::Start)
            .push(first)
            .push(hidden)
            .push(third);
        let mut tree = UiTree::new(Box::new(root));
        let metrics = ProbeCtx::new(200.0, 60.0);
        tree.layout(Size::new(200.0, 60.0), &metrics);

        let first_rect = tree.find("first").expect("first").rect();
        let hidden_rect = tree.find("hidden").expect("hidden").rect();
        let third_rect = tree.find("third").expect("third").rect();
        assert_eq!(first_rect.x, 0.0);
        assert_eq!(hidden_rect.x, 40.0);
        assert_eq!(third_rect.x, 80.0);
        assert_eq!(hidden_rect.w, 40.0);
        assert_eq!(hidden_rect.h, 20.0);
        assert!(
            !hidden_rect.is_empty(),
            "隐藏节点仍参与 Flex 测量与排布，必须保留布局占位"
        );
        assert!(
            tree.rect_of("hidden").is_none(),
            "隐藏节点不应进入绘制/命中矩形索引"
        );

        render_once(&mut tree);
        let renders = logs.renders.borrow().clone();
        assert_eq!(
            renders.iter().filter(|id| **id == "hidden").count(),
            0,
            "隐藏节点不得绘制"
        );
        assert_eq!(renders.iter().filter(|id| **id == "first").count(), 1);
        assert_eq!(renders.iter().filter(|id| **id == "third").count(), 1);
        assert_ne!(
            tree.hit_test(Pos::new(60.0, 10.0)).as_deref(),
            Some("hidden")
        );

        assert_eq!(
            tree.set_focus(Some("hidden".to_string())),
            Err(FocusError::NotFocusable)
        );
        tree.set_focus(Some("first".to_string()))
            .expect("first focus");
        assert!(tree.focus_next(1));
        assert_eq!(tree.focus(), Some("third"), "Tab 顺序必须跳过隐藏节点");

        let snapshot = tree.snapshot();
        assert!(!snapshot_has(&snapshot, "hidden"));
        assert!(snapshot_has(&snapshot, "first"));
        assert!(snapshot_has(&snapshot, "third"));
        let snapshot_json = tree.snapshot_json();
        assert!(!snapshot_json_has_id(&snapshot_json, "hidden"));
        assert!(snapshot_json_has_id(&snapshot_json, "first"));
        assert!(tree
            .debug_query_nodes(&Query::parse("id=hidden").unwrap(), 16)
            .is_empty());
        assert!(tree
            .debug_inspect_nodes(16)
            .iter()
            .all(|node| node.id != "hidden"));
        assert!(tree.node_semantics("hidden").is_none());

        logs.events.borrow_mut().clear();
        assert_eq!(
            tree.dispatch_to("hidden", &action("probe")),
            EventResult::Ignored
        );
        assert!(
            logs.events
                .borrow()
                .iter()
                .all(|entry| !entry.starts_with("hidden:")),
            "定向事件不得投给隐藏节点"
        );

        logs.events.borrow_mut().clear();
        tree.dispatch(&UiEvent::Tick);
        assert_eq!(tree.tick_subscribers(), 2, "隐藏节点不得计入 Tick 订阅者");
        let events = logs.events.borrow();
        assert_eq!(events.iter().filter(|e| *e == "first:tick").count(), 1);
        assert_eq!(events.iter().filter(|e| *e == "third:tick").count(), 1);
        assert!(events.iter().all(|entry| !entry.starts_with("hidden:")));
        drop(events);

        hidden_handle.set_visibility(Visibility::Visible);
    }

    #[test]
    fn hidden_parent_recursively_hides_subtree_but_layout_still_arranges_descendants() {
        let logs = Rc::new(ProbeLogs::default());
        let child_opts = ProbeOptions {
            focusable: true,
            wants_tick: true,
            ..ProbeOptions::default()
        };
        let (child, _) = VisibilityProbe::make(
            "child",
            Size::new(40.0, 20.0),
            Visibility::Visible,
            Vec::new(),
            child_opts,
            &logs,
        );
        let (parent, _) = VisibilityProbe::make(
            "parent",
            Size::new(120.0, 60.0),
            Visibility::Hidden,
            vec![child],
            ProbeOptions::default(),
            &logs,
        );
        let root = Flex::row("root").align(Align::Start).push(parent);
        let mut tree = UiTree::new(Box::new(root));
        let metrics = ProbeCtx::new(200.0, 60.0);
        tree.layout(Size::new(200.0, 60.0), &metrics);

        let child_rect = tree.find("child").expect("child").rect();
        assert!(
            !child_rect.is_empty(),
            "祖先隐藏时其子树仍必须完成 layout，不能留下陈旧矩形"
        );
        assert!(tree.rect_of("parent").is_none());
        assert!(tree.rect_of("child").is_none());
        render_once(&mut tree);
        assert!(logs.renders.borrow().is_empty());
        assert!(tree.hit_test(Pos::new(20.0, 20.0)).as_deref() != Some("child"));
        assert_eq!(
            tree.set_focus(Some("child".to_string())),
            Err(FocusError::NotFocusable)
        );

        let snapshot = tree.snapshot();
        assert!(!snapshot_has(&snapshot, "parent"));
        assert!(!snapshot_has(&snapshot, "child"));
        let snapshot_json = tree.snapshot_json();
        assert!(!snapshot_json_has_id(&snapshot_json, "parent"));
        assert!(!snapshot_json_has_id(&snapshot_json, "child"));
        assert!(tree
            .debug_query_nodes(&Query::parse("").unwrap(), 16)
            .iter()
            .all(|node| node.id != "parent" && node.id != "child"));
        assert!(tree
            .debug_inspect_nodes(16)
            .iter()
            .all(|node| node.id != "parent" && node.id != "child"));
        assert!(tree.node_semantics("parent").is_none());
        assert!(tree.node_semantics("child").is_none());

        assert_eq!(
            tree.dispatch_to("parent", &action("probe")),
            EventResult::Ignored
        );
        assert_eq!(
            tree.dispatch_to("child", &action("probe")),
            EventResult::Ignored
        );
        assert!(logs.events.borrow().is_empty());
        tree.dispatch(&UiEvent::Tick);
        assert_eq!(tree.tick_subscribers(), 0);
        assert!(logs.events.borrow().is_empty());
        assert!(logs.renders.borrow().is_empty());
    }

    #[test]
    fn visibility_flip_rebuilds_indices_and_dirties_old_and_new_areas() {
        let logs = Rc::new(ProbeLogs::default());
        let (flip, handle) = VisibilityProbe::make(
            "flip",
            Size::new(40.0, 20.0),
            Visibility::Visible,
            Vec::new(),
            ProbeOptions::default(),
            &logs,
        );
        let root = Flex::row("root").align(Align::Start).push(flip);
        let mut tree = UiTree::new(Box::new(root));
        let metrics = ProbeCtx::new(200.0, 60.0);
        tree.layout(Size::new(200.0, 60.0), &metrics);
        let old_rect = tree.find("flip").expect("flip").rect();
        assert!(!old_rect.is_empty());
        render_once(&mut tree);
        assert!(tree.dirty().is_empty());
        assert_eq!(
            logs.renders
                .borrow()
                .iter()
                .filter(|id| **id == "flip")
                .count(),
            1
        );
        assert!(tree.subscribe("flip", std::time::Duration::from_secs(1)));

        handle.set_visibility(Visibility::Hidden);
        tree.mark_layout_dirty("flip");
        tree.request_layout();
        tree.layout(Size::new(200.0, 60.0), &metrics);
        assert!(
            tree.rect_of("flip").is_none(),
            "隐藏后布局必须重建索引并移除旧条目"
        );
        assert_eq!(
            tree.find("flip").expect("still mounted").rect(),
            old_rect,
            "隐藏只是语义/绘制状态翻转，节点仍参与占位布局"
        );
        assert!(!tree.dirty().is_empty());
        assert!(
            tree.dirty().intersects(old_rect),
            "隐藏后必须标脏旧矩形，避免残影"
        );
        render_once(&mut tree);
        assert_eq!(
            logs.renders
                .borrow()
                .iter()
                .filter(|id| **id == "flip")
                .count(),
            1,
            "隐藏后的重绘不得再次调用该节点的 render"
        );
        assert!(tree.dirty().is_empty());
        let hidden_updates = tree.poll_subscriptions(Instant::now() + Duration::from_secs(2));
        assert!(hidden_updates.is_empty(), "隐藏节点不应推送语义更新");
        assert_eq!(
            tree.subscription_count(),
            1,
            "订阅必须跟随挂载实例保留，以便重新显示后继续工作"
        );

        handle.set_visibility(Visibility::Visible);
        tree.mark_layout_dirty("flip");
        tree.request_layout();
        tree.layout(Size::new(200.0, 60.0), &metrics);
        assert_eq!(tree.rect_of("flip"), Some(old_rect));
        assert!(
            tree.dirty().intersects(old_rect),
            "重新显示必须标脏新矩形，否则节点不会重新出现"
        );
        render_once(&mut tree);
        assert_eq!(
            logs.renders
                .borrow()
                .iter()
                .filter(|id| **id == "flip")
                .count(),
            2
        );
        assert_eq!(tree.subscription_count(), 1, "重新显示不能丢失原有订阅");
        assert!(tree
            .debug_query_nodes(&Query::parse("id=flip").unwrap(), 4)
            .iter()
            .any(|node| node.id == "flip"));
    }

    #[test]
    fn equal_count_visibility_swap_dirties_hidden_old_and_appearing_new_rects() {
        let logs = Rc::new(ProbeLogs::default());
        let (a, a_handle) = VisibilityProbe::make(
            "a",
            Size::new(40.0, 20.0),
            Visibility::Visible,
            Vec::new(),
            ProbeOptions::default(),
            &logs,
        );
        let (b, b_handle) = VisibilityProbe::make(
            "b",
            Size::new(40.0, 20.0),
            Visibility::Hidden,
            Vec::new(),
            ProbeOptions::default(),
            &logs,
        );
        let root = Flex::row("root").align(Align::Start).push(a).push(b);
        let mut tree = UiTree::new(Box::new(root));
        let metrics = ProbeCtx::new(200.0, 60.0);
        tree.layout(Size::new(200.0, 60.0), &metrics);

        let a_rect = tree.rect_of("a").expect("visible a");
        let b_rect = tree.find("b").expect("mounted b").rect();
        assert!(!a_rect.is_empty());
        assert!(!b_rect.is_empty());
        assert!(tree.rect_of("b").is_none());
        render_once(&mut tree);
        assert!(tree.dirty().is_empty());

        a_handle.set_visibility(Visibility::Hidden);
        b_handle.set_visibility(Visibility::Visible);
        tree.mark_layout_dirty("root");
        tree.request_layout();
        tree.layout(Size::new(200.0, 60.0), &metrics);

        assert!(!tree.layout_stats().skipped);
        assert_eq!(tree.rect_of("a"), None);
        assert_eq!(tree.rect_of("b"), Some(b_rect));
        assert!(
            tree.dirty().intersects(a_rect),
            "隐藏旧节点必须标脏旧矩形，避免残影"
        );
        assert!(
            tree.dirty().intersects(b_rect),
            "等数量替换中新显示节点也必须标脏，不能因节点总数未变而漏画"
        );
    }

    #[test]
    fn tick_broadcast_reaches_subscribers_inside_popup_without_double_counting() {
        let logs = Rc::new(ProbeLogs::default());
        let (popup_child, _) = VisibilityProbe::make(
            "popup-child",
            Size::new(40.0, 20.0),
            Visibility::Visible,
            Vec::new(),
            ProbeOptions {
                wants_tick: true,
                ..ProbeOptions::default()
            },
            &logs,
        );
        let (popup, _) = VisibilityProbe::make(
            "popup",
            Size::new(80.0, 40.0),
            Visibility::Visible,
            vec![popup_child],
            ProbeOptions::default(),
            &logs,
        );
        let (main, _) = VisibilityProbe::make(
            "main",
            Size::new(40.0, 20.0),
            Visibility::Visible,
            Vec::new(),
            ProbeOptions {
                wants_tick: true,
                ..ProbeOptions::default()
            },
            &logs,
        );
        let (root, _) = VisibilityProbe::make(
            "root",
            Size::new(200.0, 100.0),
            Visibility::Visible,
            vec![main],
            ProbeOptions::default(),
            &logs,
        );
        let mut tree = UiTree::new(root);
        let metrics = ProbeCtx::new(200.0, 100.0);
        assert!(tree.open_popup(popup, Rect::new(20.0, 20.0, 80.0, 40.0)));
        tree.layout(Size::new(200.0, 100.0), &metrics);
        logs.events.borrow_mut().clear();

        let result = tree.dispatch(&UiEvent::Tick);

        assert_eq!(result, EventResult::Redraw);
        assert_eq!(
            tree.tick_subscribers(),
            2,
            "主树与可见浮层内的 Tick 订阅者都必须计入"
        );
        let events = logs.events.borrow();
        assert_eq!(
            events.iter().filter(|entry| *entry == "main:tick").count(),
            1
        );
        assert_eq!(
            events
                .iter()
                .filter(|entry| *entry == "popup-child:tick")
                .count(),
            1
        );
    }

    #[test]
    fn tick_relayout_requests_persist_and_keep_next_wait_on_fast_path() {
        let logs = Rc::new(ProbeLogs::default());
        let (probe, _) = VisibilityProbe::make(
            "probe",
            Size::new(60.0, 20.0),
            Visibility::Visible,
            Vec::new(),
            ProbeOptions {
                wants_tick: true,
                relayout_on_tick: true,
                ..ProbeOptions::default()
            },
            &logs,
        );
        let root = Flex::row("root").align(Align::Start).push(probe);
        let mut tree = UiTree::new(Box::new(root));
        let metrics = ProbeCtx::new(200.0, 60.0);
        tree.layout(Size::new(200.0, 60.0), &metrics);
        render_once(&mut tree);
        assert!(tree.dirty().is_empty());
        assert!(!tree.take_layout_request());
        logs.events.borrow_mut().clear();

        let result = tree.dispatch(&UiEvent::Tick);

        assert_eq!(result, EventResult::Relayout);
        assert_eq!(
            tree.tick_subscribers(),
            0,
            "组件取消 wants_tick 后订阅计数必须同步归零"
        );
        assert!(
            tree.take_layout_request(),
            "Tick 的 Relayout 必须持久化为树级重排请求，供运行时下一帧消费"
        );
        assert!(!tree.dirty().is_empty(), "Tick 请求重排时必须留下重绘脏区");
        tree.layout(Size::new(200.0, 60.0), &metrics);
        assert!(
            !tree.layout_stats().skipped,
            "Tick 标脏的节点必须使下一次 layout 真正执行"
        );
        assert_eq!(
            logs.events
                .borrow()
                .iter()
                .filter(|entry| *entry == "probe:tick")
                .count(),
            1
        );
    }

    #[test]
    fn hidden_popup_is_inert_but_remains_open_until_explicitly_closed() {
        let logs = Rc::new(ProbeLogs::default());
        let (root, _) = VisibilityProbe::make(
            "root",
            Size::new(200.0, 100.0),
            Visibility::Visible,
            Vec::new(),
            ProbeOptions::default(),
            &logs,
        );
        let (popup_child, _) = VisibilityProbe::make(
            "popup-child",
            Size::new(40.0, 20.0),
            Visibility::Visible,
            Vec::new(),
            ProbeOptions {
                focusable: true,
                wants_tick: true,
                ..ProbeOptions::default()
            },
            &logs,
        );
        let (popup, _) = VisibilityProbe::make(
            "popup",
            Size::new(80.0, 40.0),
            Visibility::Hidden,
            vec![popup_child],
            ProbeOptions::default(),
            &logs,
        );
        let mut tree = UiTree::new(root);
        assert!(tree.open_modal_popup(popup, Rect::new(20.0, 20.0, 80.0, 40.0)));
        let metrics = ProbeCtx::new(200.0, 100.0);
        tree.layout(Size::new(200.0, 100.0), &metrics);
        render_once(&mut tree);

        assert!(tree.has_popup(), "隐藏浮层仍处于打开/挂载状态");
        assert_eq!(tree.popups().len(), 1);
        assert!(tree.popup_rect("popup").is_some());
        assert!(
            tree.modal_popup().is_none(),
            "隐藏的 modal popup 不得拦截底层"
        );
        assert!(tree.hit_test(Pos::new(40.0, 30.0)).as_deref() != Some("popup"));
        assert!(tree.hit_test(Pos::new(40.0, 30.0)).as_deref() != Some("popup-child"));
        assert_eq!(
            tree.set_focus(Some("popup-child".to_string())),
            Err(FocusError::NotFocusable)
        );
        assert_eq!(
            tree.dispatch_to("popup", &action("probe")),
            EventResult::Ignored
        );
        assert_eq!(
            tree.dispatch_to("popup-child", &action("probe")),
            EventResult::Ignored
        );
        assert!(
            tree.has_popup(),
            "定向派发前的 sweep 不得把隐藏浮层当作已关闭浮层删除"
        );

        assert!(logs
            .renders
            .borrow()
            .iter()
            .all(|id| *id != "popup" && *id != "popup-child"));
        let snapshot = tree.snapshot();
        assert!(!snapshot_has(&snapshot, "popup"));
        assert!(!snapshot_has(&snapshot, "popup-child"));
        let snapshot_json = tree.snapshot_json();
        assert!(!snapshot_json_has_id(&snapshot_json, "popup"));
        match snapshot_json.get("popups") {
            Some(Json::Arr(popups)) => assert!(popups.is_empty()),
            _ => panic!("snapshot_json 必须包含 popups 数组"),
        }
        assert!(tree
            .debug_query_nodes(&Query::parse("id=popup").unwrap(), 16)
            .is_empty());
        assert!(tree
            .debug_inspect_nodes(16)
            .iter()
            .all(|node| node.id != "popup" && node.id != "popup-child"));
        assert!(tree.node_semantics("popup-child").is_none());

        logs.events.borrow_mut().clear();
        tree.dispatch(&UiEvent::Tick);
        assert_eq!(tree.tick_subscribers(), 0);
        assert!(logs.events.borrow().is_empty());
        assert!(logs
            .renders
            .borrow()
            .iter()
            .all(|id| *id != "popup" && *id != "popup-child"));

        assert!(tree.close_popup("popup"));
        assert!(!tree.has_popup());
    }

    #[test]
    fn hiding_captured_focused_target_clears_focus_and_notifies_capture_loss() {
        let logs = Rc::new(ProbeLogs::default());
        let (target, _) = VisibilityProbe::make(
            "target",
            Size::new(100.0, 40.0),
            Visibility::Visible,
            Vec::new(),
            ProbeOptions {
                focusable: true,
                capture_on_down: true,
                hide_on_action: Some("hide"),
                ..ProbeOptions::default()
            },
            &logs,
        );
        let root = Flex::row("root").align(Align::Start).push(target);
        let mut tree = UiTree::new(Box::new(root));
        let metrics = ProbeCtx::new(200.0, 60.0);
        tree.layout(Size::new(200.0, 60.0), &metrics);
        render_once(&mut tree);

        tree.set_focus(Some("target".to_string()))
            .expect("target focus");
        tree.dispatch(&UiEvent::MouseDown {
            pos: Pos::new(10.0, 10.0),
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
        });
        assert!(tree.primary_capture().is_some(), "前置：target 应持有捕获");

        assert_eq!(
            tree.dispatch_to("target", &action("hide")),
            EventResult::Relayout
        );
        tree.layout(Size::new(200.0, 60.0), &metrics);

        assert!(tree.focus().is_none(), "隐藏焦点目标后框架焦点必须清空");
        assert!(tree.primary_capture().is_none(), "隐藏会使捕获失效并移除");
        let events = logs.events.borrow().clone();
        assert!(events.iter().any(|entry| entry == "target:focus:true"));
        assert!(events.iter().any(|entry| entry == "target:capture_lost"));
        assert!(events.iter().any(|entry| entry == "target:focus:false"));
        assert!(tree.rect_of("target").is_none());

        render_once(&mut tree);
        assert_eq!(
            logs.renders
                .borrow()
                .iter()
                .filter(|id| **id == "target")
                .count(),
            1,
            "隐藏后不再绘制目标"
        );
    }

    #[test]
    fn hidden_root_exposes_no_descendants_or_interaction() {
        let logs = Rc::new(ProbeLogs::default());
        let (child, _) = VisibilityProbe::make(
            "child",
            Size::new(40.0, 20.0),
            Visibility::Visible,
            Vec::new(),
            ProbeOptions {
                focusable: true,
                wants_tick: true,
                ..ProbeOptions::default()
            },
            &logs,
        );
        let (root, _) = VisibilityProbe::make(
            "root",
            Size::new(200.0, 100.0),
            Visibility::Hidden,
            vec![child],
            ProbeOptions::default(),
            &logs,
        );
        let mut tree = UiTree::new(root);
        let metrics = ProbeCtx::new(200.0, 100.0);
        tree.layout(Size::new(200.0, 100.0), &metrics);
        render_once(&mut tree);

        assert!(!tree.find("child").expect("child").rect().is_empty());
        assert!(tree.hit_test(Pos::new(10.0, 10.0)).is_none());
        assert_eq!(
            tree.set_focus(Some("child".to_string())),
            Err(FocusError::NotFocusable)
        );
        let snapshot = tree.snapshot();
        assert_eq!(snapshot.id, "root");
        assert!(
            snapshot.children.is_empty(),
            "隐藏根不能把仍可见的后代暴露给无障碍树"
        );
        let snapshot_json = tree.snapshot_json();
        assert!(snapshot_json_has_id(&snapshot_json, "root"));
        assert!(!snapshot_json_has_id(&snapshot_json, "child"));
        assert!(tree
            .debug_query_nodes(&Query::parse("").unwrap(), 16)
            .is_empty());
        assert!(tree.debug_inspect_nodes(16).is_empty());
        assert!(tree.node_semantics("root").is_none());
        assert_eq!(
            tree.dispatch_to("root", &action("probe")),
            EventResult::Ignored
        );
        assert_eq!(
            tree.dispatch_to("child", &action("probe")),
            EventResult::Ignored
        );
        tree.dispatch(&UiEvent::Tick);
        assert_eq!(tree.tick_subscribers(), 0);
        assert!(logs.events.borrow().is_empty());
        assert!(logs.renders.borrow().is_empty());
        assert!(!tree.find("child").expect("child").rect().is_empty());
    }
}

#[cfg(test)]
mod announcement_tests {
    use super::*;
    use crate::{Constraints, TextStyle};

    struct Root;

    impl Widget for Root {
        fn id(&self) -> &str {
            "root"
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut crate::layout::LayoutCache,
        ) -> Size {
            constraints.constrain(constraints.max)
        }

        fn arrange(
            &mut self,
            _rect: Rect,
            _metrics: &dyn TextMetrics,
            _cache: &mut crate::layout::LayoutCache,
        ) {
        }

        fn rect(&self) -> Rect {
            Rect::ZERO
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn semantics(&self) -> Semantics {
            Semantics::default().exposed(true)
        }
    }

    struct Metrics;

    impl TextMetrics for Metrics {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 7.0, 14.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            14.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    fn tree() -> UiTree {
        let mut tree = UiTree::new(Box::new(Root));
        tree.layout(Size::new(320.0, 200.0), &Metrics);
        tree
    }

    #[test]
    fn announce_dedupes_and_exposes_stable_live_nodes() {
        let mut tree = tree();
        assert!(
            tree.snapshot().find(ANNOUNCEMENT_POLITE_ID).is_none(),
            "没有公告时不应凭空多出 live 节点"
        );

        assert_eq!(tree.announce("   ", AnnouncementPriority::Polite), 0);
        assert!(tree.announcements().is_empty());

        let sequence = tree.announce("  Saved  ", AnnouncementPriority::Polite);
        assert_eq!(sequence, 1);
        assert_eq!(
            tree.latest_announcement(AnnouncementPriority::Polite)
                .expect("polite announcement")
                .text,
            "Saved",
            "公告文本必须去除首尾空白"
        );
        assert_eq!(tree.announcement_sequence(), 1);

        let snapshot = tree.snapshot();
        let polite = snapshot
            .find(ANNOUNCEMENT_POLITE_ID)
            .expect("polite live node");
        assert_eq!(polite.role, Role::STATUS);
        assert_eq!(polite.semantics.label, "Saved");
        assert_eq!(polite.semantics.live, LiveRegion::Polite);
        assert!(polite.semantics.exposed_to_ai);
        assert_eq!(
            polite
                .semantics
                .state
                .get("sequence")
                .and_then(crate::Json::as_f64),
            Some(1.0)
        );
        let assertive = snapshot
            .find(ANNOUNCEMENT_ASSERTIVE_ID)
            .expect("assertive live node exists while announcements are active");
        assert_eq!(assertive.role, Role::ALERT);
        assert!(assertive.semantics.label.is_empty());
        assert_eq!(assertive.semantics.live, LiveRegion::Assertive);

        assert_eq!(
            tree.announce("Saved", AnnouncementPriority::Polite),
            sequence,
            "连续重复的同优先级同文本必须去重"
        );
        assert_eq!(tree.announcements().len(), 1);

        assert_eq!(
            tree.announce("Disk full", AnnouncementPriority::Assertive),
            2
        );
        let snapshot = tree.snapshot();
        let assertive = snapshot
            .find(ANNOUNCEMENT_ASSERTIVE_ID)
            .expect("assertive live node");
        assert_eq!(assertive.semantics.label, "Disk full");
        assert_eq!(
            snapshot
                .find(ANNOUNCEMENT_POLITE_ID)
                .expect("polite live node")
                .semantics
                .label,
            "Saved",
            "不同优先级不能互相覆盖"
        );
    }

    #[test]
    fn announce_dedupes_only_against_the_immediately_previous_announcement() {
        let mut tree = tree();
        assert_eq!(tree.announce("Saved", AnnouncementPriority::Polite), 1);
        assert_eq!(
            tree.announce("Disk full", AnnouncementPriority::Assertive),
            2
        );
        assert_eq!(
            tree.announce("Saved", AnnouncementPriority::Polite),
            3,
            "被另一优先级公告插队后，同文本 polite 公告必须重新分配序号"
        );
        assert_eq!(tree.announcements().len(), 3);
        assert_eq!(tree.announcement_sequence(), 3);

        let snapshot = tree.snapshot();
        let polite = snapshot
            .find(ANNOUNCEMENT_POLITE_ID)
            .expect("polite live node");
        assert_eq!(polite.semantics.label, "Saved");
        assert_eq!(
            polite
                .semantics
                .state
                .get("sequence")
                .and_then(crate::Json::as_f64),
            Some(3.0),
            "polite live 节点必须暴露最新公告序号"
        );
        let assertive = snapshot
            .find(ANNOUNCEMENT_ASSERTIVE_ID)
            .expect("assertive live node");
        assert_eq!(assertive.semantics.label, "Disk full");
        assert_eq!(
            assertive
                .semantics
                .state
                .get("sequence")
                .and_then(crate::Json::as_f64),
            Some(2.0),
            "assertive live 节点必须保留自身最新序号"
        );

        assert_eq!(
            tree.announce("Saved", AnnouncementPriority::Polite),
            3,
            "紧邻的重复同优先级同文本公告仍应去重"
        );
        assert_eq!(
            tree.announce("Saved", AnnouncementPriority::Assertive),
            4,
            "相同文本的不同优先级不得去重"
        );
        assert_eq!(tree.announcements().len(), 4);
    }

    #[test]
    fn clear_removes_live_nodes_without_rewinding_sequence() {
        let mut tree = tree();
        assert_eq!(tree.announce("one", AnnouncementPriority::Polite), 1);
        assert!(tree.snapshot().find(ANNOUNCEMENT_POLITE_ID).is_some());

        assert!(tree.clear_announcements());
        assert!(!tree.clear_announcements(), "空历史清空返回 false");
        let snapshot = tree.snapshot();
        assert!(snapshot.find(ANNOUNCEMENT_POLITE_ID).is_none());
        assert!(snapshot.find(ANNOUNCEMENT_ASSERTIVE_ID).is_none());
        assert_eq!(tree.announcement_sequence(), 1, "清空不得回退序号");

        assert_eq!(tree.announce("two", AnnouncementPriority::Polite), 2);
    }

    #[test]
    fn announcement_history_is_bounded_but_latest_per_priority_survives() {
        let mut tree = tree();
        for index in 0..(MAX_ANNOUNCEMENTS + 8) {
            tree.announce(format!("polite {index}"), AnnouncementPriority::Polite);
        }
        assert_eq!(tree.announcements().len(), MAX_ANNOUNCEMENTS);
        let latest = tree
            .latest_announcement(AnnouncementPriority::Polite)
            .expect("latest polite");
        assert_eq!(latest.text, format!("polite {}", MAX_ANNOUNCEMENTS + 7));

        tree.announce("urgent", AnnouncementPriority::Assertive);
        assert_eq!(tree.announcements().len(), MAX_ANNOUNCEMENTS);
        assert!(
            tree.latest_announcement(AnnouncementPriority::Polite)
                .is_some(),
            "加入另一优先级后，各优先级的最近公告仍应可查询"
        );
        assert_eq!(
            tree.latest_announcement(AnnouncementPriority::Assertive)
                .expect("latest assertive")
                .text,
            "urgent"
        );
    }
}

#[cfg(test)]
mod semantic_hash_tests {
    use super::*;
    use crate::json::Json;
    use crate::widget::{Axis, PopupKind, TextMetrics};
    use crate::{Constraints, TextStyle};
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    fn base_semantics() -> Semantics {
        Semantics::default().exposed(true)
    }

    fn accessibility_variants() -> [(&'static str, Semantics); 4] {
        let base = base_semantics();
        [
            ("props", base.clone().prop("multiline", "true")),
            ("active_descendant", base.clone().active_descendant("row-2")),
            ("modal", base.clone().modal(true)),
            ("text_selection", base.clone().text_selection(0, 1)),
        ]
    }

    #[test]
    fn semantic_hash_covers_exported_accessibility_fields() {
        let baseline = hash_semantics(Role("dialog"), &base_semantics());
        for (field, variant) in accessibility_variants() {
            assert_ne!(
                baseline,
                hash_semantics(Role("dialog"), &variant),
                "{field} 变化必须改变语义哈希"
            );
        }

        let selection_a = base_semantics().text_selection(0, 1);
        let selection_b = base_semantics().text_selection(0, 2);
        assert_ne!(
            hash_semantics(Role::TEXT_INPUT, &selection_a),
            hash_semantics(Role::TEXT_INPUT, &selection_b),
            "文本选区的焦点偏移变化必须改变语义哈希"
        );
    }

    #[test]
    fn semantic_hash_preserves_prop_key_value_boundaries() {
        let left = base_semantics().prop("ab", "c");
        let right = base_semantics().prop("a", "bc");
        assert_ne!(
            hash_semantics(Role::PANEL, &left),
            hash_semantics(Role::PANEL, &right),
            "props 的 key/value 边界不能被拼接哈希吞掉"
        );
    }

    struct SemanticsRoot {
        id: &'static str,
        role: Rc<Cell<Role>>,
        semantics: Rc<RefCell<Semantics>>,
    }

    impl Widget for SemanticsRoot {
        fn id(&self) -> &str {
            self.id
        }

        fn role(&self) -> Role {
            self.role.get()
        }

        fn focusable(&self) -> bool {
            true
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut crate::layout::LayoutCache,
        ) -> Size {
            constraints.constrain(constraints.max)
        }

        fn arrange(
            &mut self,
            _rect: Rect,
            _metrics: &dyn TextMetrics,
            _cache: &mut crate::layout::LayoutCache,
        ) {
        }

        fn rect(&self) -> Rect {
            Rect::ZERO
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn semantics(&self) -> Semantics {
            self.semantics.borrow().clone()
        }
    }

    struct Metrics;

    impl TextMetrics for Metrics {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 7.0, 14.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            14.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    #[test]
    fn refresh_semantics_bumps_revision_for_new_hashed_fields() {
        for (field, next) in accessibility_variants() {
            let shared = Rc::new(RefCell::new(base_semantics()));
            let mut tree = UiTree::new(Box::new(SemanticsRoot {
                id: "semantic-node",
                role: Rc::new(Cell::new(Role("dialog"))),
                semantics: Rc::clone(&shared),
            }));
            tree.layout(Size::new(100.0, 100.0), &Metrics);
            let before = tree.effective_revision("semantic-node");

            *shared.borrow_mut() = next;
            tree.pending_semantic.insert("semantic-node".into());
            tree.refresh_semantics();

            assert_eq!(
                tree.effective_revision("semantic-node"),
                before + 1,
                "{field} 变化必须使动态语义 revision 推进一次"
            );
        }
    }

    fn semantic_tree(initial: Semantics) -> (UiTree, Rc<RefCell<Semantics>>, Rc<Cell<Role>>) {
        let shared = Rc::new(RefCell::new(initial));
        let role = Rc::new(Cell::new(Role("dialog")));
        let mut tree = UiTree::new(Box::new(SemanticsRoot {
            id: "semantic-node",
            role: Rc::clone(&role),
            semantics: Rc::clone(&shared),
        }));
        tree.layout(Size::new(100.0, 100.0), &Metrics);
        (tree, shared, role)
    }

    fn publish_semantics(tree: &mut UiTree, shared: &Rc<RefCell<Semantics>>, next: Semantics) {
        *shared.borrow_mut() = next;
        tree.pending_semantic.insert("semantic-node".into());
        tree.refresh_semantics();
    }

    fn next_subscription_patch(tree: &mut UiTree) -> Json {
        let events = tree.poll_subscriptions(Instant::now());
        assert_eq!(events.len(), 1, "应当只产生一个 state_changed 事件");
        let event = &events[0];
        assert_eq!(
            event.get("event").and_then(Json::as_str),
            Some("state_changed")
        );
        assert_eq!(
            event.get("id").and_then(Json::as_str),
            Some("semantic-node")
        );
        assert!(event.get("rev").and_then(Json::as_f64).is_some());
        event.get("patch").expect("缺少 patch").clone()
    }

    fn assert_single_patch(field: &str, initial: Semantics, next: Semantics, expected: Json) {
        let (mut tree, shared, _) = semantic_tree(initial);
        assert!(tree.subscribe("semantic-node", Duration::from_millis(0)));
        publish_semantics(&mut tree, &shared, next);
        assert_eq!(
            next_subscription_patch(&mut tree),
            expected,
            "{field} 变化必须进入 state_changed patch"
        );
        assert!(
            tree.poll_subscriptions(Instant::now()).is_empty(),
            "语义未继续变化时不得重复推送"
        );
    }

    #[test]
    fn subscription_patch_covers_all_exported_fields() {
        let base = base_semantics();
        let cases = [
            (
                "label",
                base.clone().label("Next"),
                Json::obj().set("label", "Next"),
            ),
            (
                "value",
                base.clone().value("42"),
                Json::obj().set("value", "42"),
            ),
            (
                "description",
                base.clone().description("Details"),
                Json::obj().set("description", "Details"),
            ),
            (
                "disabled",
                base.clone().disabled(true),
                Json::obj().set("disabled", true),
            ),
            (
                "required",
                base.clone().required(true),
                Json::obj().set("required", true),
            ),
            (
                "invalid",
                base.clone().invalid(true),
                Json::obj().set("invalid", true),
            ),
            (
                "orientation",
                base.clone().orientation(Axis::Vertical),
                Json::obj().set("orientation", "vertical"),
            ),
            (
                "props",
                base.clone().prop("multiline", "true"),
                Json::obj().set("props", Json::obj().set("multiline", "true")),
            ),
            (
                "exposed_to_ai",
                base.clone().exposed(false),
                Json::obj().set("exposed_to_ai", false),
            ),
            (
                "actions",
                base.clone().action("activate"),
                Json::obj().set(
                    "actions",
                    Json::Arr(vec![Json::obj()
                        .set("name", "activate")
                        .set("input", "none")]),
                ),
            ),
            (
                "expanded",
                base.clone().expanded(false),
                Json::obj().set("expanded", false),
            ),
            (
                "has_popup",
                base.clone().has_popup(PopupKind::Menu),
                Json::obj().set("has_popup", "menu"),
            ),
            (
                "controls",
                base.clone().controls("row-1"),
                Json::obj().set("controls", Json::Arr(vec![Json::Str("row-1".into())])),
            ),
            (
                "active_descendant",
                base.clone().active_descendant("row-2"),
                Json::obj().set("active_descendant", "row-2"),
            ),
            (
                "checked",
                base.clone().checked(true),
                Json::obj().set("checked", true),
            ),
            (
                "selected",
                base.clone().selected(true),
                Json::obj().set("selected", true),
            ),
            ("level", base.clone().level(2), Json::obj().set("level", 2)),
            (
                "value_range",
                base.clone().value_range(0.0, 100.0),
                Json::obj().set(
                    "value_range",
                    Json::Arr(vec![Json::Num(0.0), Json::Num(100.0)]),
                ),
            ),
            (
                "value_step",
                base.clone().value_step(5.0),
                Json::obj().set("value_step", 5.0),
            ),
            (
                "labelled_by",
                base.clone().labelled_by("label-id"),
                Json::obj().set("labelled_by", Json::Arr(vec![Json::Str("label-id".into())])),
            ),
            (
                "described_by",
                base.clone().described_by("desc-id"),
                Json::obj().set("described_by", Json::Arr(vec![Json::Str("desc-id".into())])),
            ),
            (
                "live",
                base.clone().live(LiveRegion::Polite),
                Json::obj().set("live", "polite"),
            ),
            (
                "modal",
                base.clone().modal(true),
                Json::obj().set("modal", true),
            ),
            (
                "text_selection",
                base.clone().text_selection(2, 5),
                Json::obj().set(
                    "text_selection",
                    Json::obj().set("anchor", 2).set("focus", 5),
                ),
            ),
        ];

        for (field, next, expected) in cases {
            assert_single_patch(field, base.clone(), next, expected);
        }
    }

    #[test]
    fn subscription_patch_reports_focus_and_role_changes() {
        let (mut tree, shared, role) = semantic_tree(base_semantics());
        assert!(tree.subscribe("semantic-node", Duration::from_millis(0)));

        assert!(tree.set_focus(Some("semantic-node".into())).is_ok());
        assert_eq!(
            next_subscription_patch(&mut tree),
            Json::obj().set("focused", true)
        );

        role.set(Role("button"));
        tree.pending_semantic.insert("semantic-node".into());
        tree.refresh_semantics();
        assert_eq!(
            next_subscription_patch(&mut tree),
            Json::obj().set("role", "button")
        );

        publish_semantics(&mut tree, &shared, base_semantics().value("updated"));
        assert_eq!(
            next_subscription_patch(&mut tree),
            Json::obj().set("value", "updated")
        );
    }

    #[test]
    fn subscription_patch_reports_changed_and_removed_state_keys() {
        let initial = base_semantics().state("alpha", 1).state("beta", 2);
        let (mut tree, shared, _) = semantic_tree(initial);
        assert!(tree.subscribe("semantic-node", Duration::from_millis(0)));

        publish_semantics(&mut tree, &shared, base_semantics().state("beta", 3));
        assert_eq!(
            next_subscription_patch(&mut tree),
            Json::obj().set("beta", 3).set("alpha", Json::Null)
        );

        publish_semantics(&mut tree, &shared, base_semantics());
        assert_eq!(
            next_subscription_patch(&mut tree),
            Json::obj().set("beta", Json::Null)
        );
    }

    #[test]
    fn subscription_patch_redacts_sensitive_payload_and_restores_it() {
        let initial = base_semantics()
            .label("Password")
            .value("old-secret")
            .description("old-hint")
            .prop("autocomplete", "current-password")
            .state("secret", "old-token")
            .text_selection(1, 2);
        let (mut tree, shared, _) = semantic_tree(initial);
        assert!(tree.subscribe("semantic-node", Duration::from_millis(0)));

        let hidden = base_semantics()
            .label("Password")
            .sensitive(true)
            .value("new-secret")
            .description("new-hint")
            .prop("token", "tok-123")
            .state("secret", "new-token")
            .text_selection(3, 4);
        publish_semantics(&mut tree, &shared, hidden.clone());
        let redacted = next_subscription_patch(&mut tree);
        assert_eq!(
            redacted,
            Json::obj()
                .set("value", "<redacted>")
                .set("description", "<redacted>")
                .set("state", Json::obj())
                .set("props", Json::obj())
                .set("sensitive", true)
                .set("text_selection", Json::Null)
        );
        let dump = redacted.dump();
        for secret in ["new-secret", "new-hint", "tok-123", "new-token"] {
            assert!(
                !dump.contains(secret),
                "敏感补丁不得泄露明文 {secret:?}: {dump}"
            );
        }

        let mut visible = hidden;
        visible.sensitive = false;
        publish_semantics(&mut tree, &shared, visible);
        assert_eq!(
            next_subscription_patch(&mut tree),
            Json::obj()
                .set("secret", "new-token")
                .set("value", "new-secret")
                .set("description", "new-hint")
                .set("props", Json::obj().set("token", "tok-123"))
                .set("sensitive", false)
                .set(
                    "text_selection",
                    Json::obj().set("anchor", 3).set("focus", 4),
                )
        );
    }
}

#[cfg(test)]
mod popup_anchor_tests {
    use super::*;
    use crate::layout::LayoutCache;
    use crate::widget::{Constraints, TextMetrics};
    use std::cell::Cell;
    use std::rc::Rc;

    struct Metrics;

    impl TextMetrics for Metrics {
        fn measure_text(&self, text: &str, _style: &crate::TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn line_height(&self, _style: &crate::TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    struct TestLeaf {
        id: &'static str,
        preferred: Size,
        rect: Rect,
    }

    impl TestLeaf {
        fn new(id: &'static str, preferred: Size) -> Self {
            Self {
                id,
                preferred,
                rect: Rect::ZERO,
            }
        }
    }

    impl Widget for TestLeaf {
        fn id(&self) -> &str {
            self.id
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(self.preferred)
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    /// 主树根：把自己铺满视口，并把唯一子控件放在共享可变矩形里。
    struct AnchorHost {
        id: &'static str,
        rect: Rect,
        target: Rc<Cell<Rect>>,
        open: Rc<Cell<bool>>,
        kids: Vec<Box<dyn Widget>>,
    }

    impl AnchorHost {
        fn new(target: Rc<Cell<Rect>>, open: Rc<Cell<bool>>, child: Box<dyn Widget>) -> Self {
            Self {
                id: "root",
                rect: Rect::ZERO,
                target,
                open,
                kids: vec![child],
            }
        }
    }

    impl Widget for AnchorHost {
        fn id(&self) -> &str {
            self.id
        }

        fn is_open(&self) -> bool {
            self.open.get()
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(400.0, 300.0))
        }

        fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
            self.rect = rect;
            let child_rect = self.target.get();
            for child in &mut self.kids {
                child.arrange(child_rect, metrics, cache);
            }
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn children(&self) -> &[Box<dyn Widget>] {
            &self.kids
        }

        fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
            Some(&mut self.kids)
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    /// 浮层容器：把自己的子控件放在相对自身左上角的固定偏移，便于验证嵌套浮层。
    struct OffsetPanel {
        id: &'static str,
        rect: Rect,
        offset: Pos,
        kids: Vec<Box<dyn Widget>>,
    }

    impl OffsetPanel {
        fn new(id: &'static str, offset: Pos, child: Box<dyn Widget>) -> Self {
            Self {
                id,
                rect: Rect::ZERO,
                offset,
                kids: vec![child],
            }
        }
    }

    impl Widget for OffsetPanel {
        fn id(&self) -> &str {
            self.id
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(120.0, 40.0))
        }

        fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
            self.rect = rect;
            let child_rect = Rect::new(rect.x + self.offset.x, rect.y + self.offset.y, 60.0, 20.0);
            for child in &mut self.kids {
                child.arrange(child_rect, metrics, cache);
            }
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn children(&self) -> &[Box<dyn Widget>] {
            &self.kids
        }

        fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
            Some(&mut self.kids)
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    fn layout_anchor_tree(
        tree: &mut UiTree,
        target: &Rc<Cell<Rect>>,
        open: &Rc<Cell<bool>>,
        next: Rect,
    ) {
        target.set(next);
        open.set(true);
        tree.clear_layout_cache();
        tree.request_layout();
        tree.layout(Size::new(400.0, 300.0), &Metrics);
    }

    fn anchor_tree(initial: Rect) -> (UiTree, Rc<Cell<Rect>>, Rc<Cell<bool>>) {
        let target = Rc::new(Cell::new(initial));
        let open = Rc::new(Cell::new(true));
        let leaf = TestLeaf::new("trigger", initial.size());
        let root = AnchorHost::new(Rc::clone(&target), Rc::clone(&open), Box::new(leaf));
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(400.0, 300.0), &Metrics);
        (tree, target, open)
    }

    #[test]
    fn following_popup_tracks_owner_movement_and_full_size() {
        let initial = Rect::new(20.0, 20.0, 80.0, 30.0);
        let (mut tree, target, open) = anchor_tree(initial);
        assert!(tree.open_popup_following(
            Box::new(TestLeaf::new("popup", Size::new(120.0, 40.0))),
            "trigger",
            initial,
        ));
        tree.layout(Size::new(400.0, 300.0), &Metrics);

        let bounds = Rect::new(0.0, 0.0, 400.0, 300.0);
        let popup_size = Size::new(120.0, 40.0);
        assert_eq!(tree.popups()[0].anchor, initial);
        assert_eq!(
            tree.popup_rect("popup"),
            Some(crate::place_popup(initial, popup_size, bounds))
        );

        let moved = Rect::new(60.0, 100.0, 110.0, 46.0);
        layout_anchor_tree(&mut tree, &target, &open, moved);
        assert_eq!(
            tree.popups()[0].anchor,
            moved,
            "锚点与 owner 整体一致时，owner 移动和缩放都应同步"
        );
        assert_eq!(
            tree.popup_rect("popup"),
            Some(crate::place_popup(moved, popup_size, bounds))
        );
    }

    #[test]
    fn following_popup_passes_invariant_checks_across_layout() {
        let initial = Rect::new(20.0, 20.0, 80.0, 30.0);
        let (mut tree, target, open) = anchor_tree(initial);
        assert!(tree.open_popup_following(
            Box::new(TestLeaf::new("invariant-popup", Size::new(120.0, 40.0))),
            "trigger",
            initial,
        ));
        tree.layout(Size::new(400.0, 300.0), &Metrics);
        assert_eq!(tree.debug_verify_invariants(), Ok(()));

        let moved = Rect::new(110.0, 90.0, 95.0, 35.0);
        layout_anchor_tree(&mut tree, &target, &open, moved);
        assert_eq!(tree.popups()[0].anchor, moved);
        assert_eq!(tree.debug_verify_invariants(), Ok(()));
    }

    #[test]
    fn following_subrect_keeps_offset_and_fails_closed_when_hidden() {
        let owner_rect = Rect::new(40.0, 40.0, 200.0, 30.0);
        let subrect = Rect::new(48.0, 44.0, 80.0, 20.0);
        let (mut tree, target, open) = anchor_tree(owner_rect);
        assert!(tree.open_popup_following(
            Box::new(TestLeaf::new("popup", Size::new(120.0, 40.0))),
            "trigger",
            subrect,
        ));
        tree.layout(Size::new(400.0, 300.0), &Metrics);
        assert_eq!(tree.popups()[0].anchor, subrect);

        let moved_owner = Rect::new(80.0, 90.0, 200.0, 30.0);
        layout_anchor_tree(&mut tree, &target, &open, moved_owner);
        assert_eq!(
            tree.popups()[0].anchor,
            Rect::new(88.0, 94.0, 80.0, 20.0),
            "子区域锚点必须保持相对 owner 左上角的偏移"
        );

        let resized_owner = Rect::new(80.0, 90.0, 260.0, 70.0);
        layout_anchor_tree(&mut tree, &target, &open, resized_owner);
        assert_eq!(
            tree.popups()[0].anchor,
            Rect::new(88.0, 94.0, 80.0, 20.0),
            "非整块子区域不应被 owner 缩放拉伸"
        );

        let last_anchor = tree.popups()[0].anchor;
        open.set(false);
        tree.clear_layout_cache();
        tree.request_layout();
        tree.layout(Size::new(400.0, 300.0), &Metrics);
        assert_eq!(
            tree.popups()[0].anchor,
            last_anchor,
            "owner 隐藏时必须保留最后锚点，不能跳到零矩形"
        );

        layout_anchor_tree(
            &mut tree,
            &target,
            &open,
            Rect::new(120.0, 110.0, 200.0, 30.0),
        );
        assert_eq!(
            tree.popups()[0].anchor,
            Rect::new(128.0, 114.0, 80.0, 20.0),
            "owner 重新可见后应恢复动态跟随"
        );
    }

    #[test]
    fn legacy_open_popup_keeps_static_anchor() {
        let initial = Rect::new(20.0, 20.0, 80.0, 30.0);
        let (mut tree, target, open) = anchor_tree(initial);
        assert!(tree.open_popup(
            Box::new(TestLeaf::new("popup", Size::new(120.0, 40.0))),
            initial,
        ));
        tree.layout(Size::new(400.0, 300.0), &Metrics);
        layout_anchor_tree(
            &mut tree,
            &target,
            &open,
            Rect::new(140.0, 150.0, 80.0, 30.0),
        );
        assert_eq!(
            tree.popups()[0].anchor,
            initial,
            "旧 open_popup 必须保留一次性静态锚点语义"
        );
    }

    #[test]
    fn nested_following_popup_uses_parent_popup_current_rect_in_same_layout() {
        let initial = Rect::new(20.0, 20.0, 80.0, 30.0);
        let (mut tree, target, open) = anchor_tree(initial);
        let inner = TestLeaf::new("inner-trigger", Size::new(60.0, 20.0));
        assert!(tree.open_popup_following(
            Box::new(OffsetPanel::new(
                "outer-popup",
                Pos::new(10.0, 12.0),
                Box::new(inner)
            )),
            "trigger",
            initial,
        ));
        tree.layout(Size::new(400.0, 300.0), &Metrics);
        let outer_rect = tree.popup_rect("outer-popup").expect("outer popup rect");
        let inner_rect = Rect::new(outer_rect.x + 10.0, outer_rect.y + 12.0, 60.0, 20.0);
        assert!(tree.open_popup_following(
            Box::new(TestLeaf::new("inner-popup", Size::new(100.0, 30.0))),
            "inner-trigger",
            inner_rect,
        ));
        tree.layout(Size::new(400.0, 300.0), &Metrics);
        assert_eq!(tree.popups()[1].anchor, inner_rect);

        layout_anchor_tree(
            &mut tree,
            &target,
            &open,
            Rect::new(100.0, 80.0, 80.0, 30.0),
        );
        let moved_outer = tree
            .popup_rect("outer-popup")
            .expect("outer popup rect after move");
        assert_ne!(moved_outer, outer_rect);
        assert_eq!(
            tree.popups()[1].anchor,
            Rect::new(moved_outer.x + 10.0, moved_outer.y + 12.0, 60.0, 20.0,),
            "上层浮层移动后，子浮层必须在同一轮布局中跟到新位置"
        );
    }

    #[test]
    fn event_ctx_take_popup_requests_pairs_owner_metadata_by_index() {
        let mut ctx = EventCtx::new(None, Size::new(400.0, 300.0));
        ctx.request_popup(
            Box::new(|| Box::new(TestLeaf::new("static-popup", Size::ZERO))),
            Rect::new(1.0, 2.0, 3.0, 4.0),
        );
        ctx.request_popup_following(
            Box::new(|| Box::new(TestLeaf::new("follow-popup", Size::ZERO))),
            "trigger",
            Rect::new(5.0, 6.0, 7.0, 8.0),
        );
        ctx.request_modal_popup(
            Box::new(|| Box::new(TestLeaf::new("modal-popup", Size::ZERO))),
            Rect::new(9.0, 10.0, 11.0, 12.0),
        );
        ctx.request_modal_popup_following(
            Box::new(|| Box::new(TestLeaf::new("modal-follow-popup", Size::ZERO))),
            "owner-2",
            Rect::new(13.0, 14.0, 15.0, 16.0),
        );

        assert_eq!(ctx.popup_requests.len(), 4);
        let requests = ctx.take_popup_requests();
        assert_eq!(
            requests
                .iter()
                .map(|(_, owner)| owner.as_deref())
                .collect::<Vec<_>>(),
            vec![None, Some("trigger"), None, Some("owner-2")]
        );
        assert_eq!(
            requests
                .iter()
                .map(|(request, _)| request.modal)
                .collect::<Vec<_>>(),
            vec![false, false, true, true]
        );
        assert!(ctx.popup_requests.is_empty());
    }
}

#[cfg(test)]
mod audit_tree_contract_tests {
    use super::*;
    use crate::event::{PointerId, PointerKind, UiEvent};
    use crate::layout::LayoutCache;
    use crate::widget::{
        Constraints, MountCtx, RenderCtx, Semantics, TextMetrics, Visibility, Widget,
    };
    use std::cell::Cell;
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::rc::Rc;

    type Counter = Rc<Cell<usize>>;

    struct Metrics;

    impl TextMetrics for Metrics {
        fn measure_text(&self, text: &str, _style: &crate::TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn line_height(&self, _style: &crate::TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    struct AuditNode {
        id: String,
        preferred: Size,
        rect: Rect,
        kids: Vec<Box<dyn Widget>>,
        logical_kids: Vec<Box<dyn Widget>>,
        child_sizes: Vec<Size>,
        focusable: bool,
        open: bool,
        disabled: bool,
        visibility: Visibility,
        modal: bool,
        selected: bool,
        layout_extra: u64,
        mounts: Option<Counter>,
        unmounts: Option<Counter>,
        measures: Option<Counter>,
    }

    impl AuditNode {
        fn new(id: impl Into<String>) -> Self {
            Self {
                id: id.into(),
                preferred: Size::new(80.0, 20.0),
                rect: Rect::ZERO,
                kids: Vec::new(),
                logical_kids: Vec::new(),
                child_sizes: Vec::new(),
                focusable: false,
                open: true,
                disabled: false,
                visibility: Visibility::Visible,
                modal: false,
                selected: false,
                layout_extra: 0,
                mounts: None,
                unmounts: None,
                measures: None,
            }
        }

        fn preferred(mut self, size: Size) -> Self {
            self.preferred = size;
            self
        }

        fn child(mut self, child: Box<dyn Widget>) -> Self {
            self.kids.push(child);
            self
        }

        fn state_child(mut self, child: Box<dyn Widget>) -> Self {
            self.logical_kids.push(child);
            self
        }

        fn focusable(mut self) -> Self {
            self.focusable = true;
            self
        }

        fn selected(mut self, selected: bool) -> Self {
            self.selected = selected;
            self
        }

        fn mount_counter(mut self, counter: Counter) -> Self {
            self.mounts = Some(counter);
            self
        }

        fn unmount_counter(mut self, counter: Counter) -> Self {
            self.unmounts = Some(counter);
            self
        }

        fn measure_counter(mut self, counter: Counter) -> Self {
            self.measures = Some(counter);
            self
        }
    }

    impl Widget for AuditNode {
        fn id(&self) -> &str {
            &self.id
        }

        fn focusable(&self) -> bool {
            self.focusable
        }

        fn is_open(&self) -> bool {
            self.open
        }

        fn is_disabled(&self) -> bool {
            self.disabled
        }

        fn visibility(&self) -> Visibility {
            self.visibility
        }

        fn is_modal(&self) -> bool {
            self.modal
        }

        fn layout_version(&self) -> u64 {
            self.layout_extra
        }

        fn semantics(&self) -> Semantics {
            Semantics::default().state("selected", self.selected)
        }

        fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
            Some(self)
        }

        fn on_mount(&mut self, _ctx: &mut MountCtx) {
            if let Some(counter) = &self.mounts {
                counter.set(counter.get() + 1);
            }
        }

        fn on_unmount(&mut self) {
            if let Some(counter) = &self.unmounts {
                counter.set(counter.get() + 1);
            }
        }

        fn measure(
            &mut self,
            metrics: &dyn TextMetrics,
            constraints: Constraints,
            cache: &mut LayoutCache,
        ) -> Size {
            if let Some(counter) = &self.measures {
                counter.set(counter.get() + 1);
            }
            self.child_sizes.clear();
            if self.kids.is_empty() {
                return constraints.constrain(self.preferred);
            }
            let max_avail = Size::new(
                if constraints.max.w.is_finite() {
                    constraints.max.w
                } else {
                    10_000.0
                },
                if constraints.max.h.is_finite() {
                    constraints.max.h
                } else {
                    10_000.0
                },
            );
            let mut total_w: f32 = 0.0;
            let mut max_h: f32 = 0.0;
            for index in 0..self.kids.len() {
                if index > 0 {
                    total_w += 4.0;
                }
                let size = cache.measure(
                    self.kids[index].as_mut(),
                    metrics,
                    Constraints::loose(max_avail),
                );
                self.child_sizes.push(size);
                total_w += size.w;
                max_h = max_h.max(size.h);
            }
            constraints.constrain(Size::new(
                total_w.max(self.preferred.w),
                max_h.max(self.preferred.h),
            ))
        }

        fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
            self.rect = rect;
            let mut x = rect.x;
            for index in 0..self.kids.len() {
                let size = self
                    .child_sizes
                    .get(index)
                    .copied()
                    .unwrap_or(Size::new(60.0, 20.0));
                let child_rect = Rect::new(x, rect.y, size.w.max(1.0), size.h.max(1.0));
                self.kids[index].arrange(child_rect, metrics, cache);
                x += child_rect.w + 4.0;
            }
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn children(&self) -> &[Box<dyn Widget>] {
            &self.kids
        }

        fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
            Some(&mut self.kids)
        }

        fn for_each_state_child(&self, f: &mut dyn FnMut(&dyn Widget)) {
            for child in &self.kids {
                f(child.as_ref());
            }
            for child in &self.logical_kids {
                f(child.as_ref());
            }
        }

        fn for_each_state_child_mut(&mut self, f: &mut dyn FnMut(&mut dyn Widget)) {
            for child in &mut self.kids {
                f(child.as_mut());
            }
            for child in &mut self.logical_kids {
                f(child.as_mut());
            }
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    #[test]
    fn duplicate_ids_include_logical_hidden_children() {
        let root = AuditNode::new("root")
            .child(Box::new(AuditNode::new("same")))
            .state_child(Box::new(AuditNode::new("same")));
        let error = match UiTree::try_new(Box::new(root)) {
            Ok(_) => panic!("duplicate logical hidden id must be rejected"),
            Err(error) => error,
        };
        assert_eq!(error.ids(), &["same".to_string()]);
    }

    #[test]
    fn removing_parent_forgets_logical_hidden_descendant_generation() {
        let root = AuditNode::new("root").child(Box::new(
            AuditNode::new("parent").state_child(Box::new(AuditNode::new("hidden"))),
        ));
        let mut tree = UiTree::new(Box::new(root));
        assert!(
            tree.generations.contains_key("hidden"),
            "逻辑隐藏子控件在挂载时必须获得 generation"
        );

        assert!(tree.remove_node("parent"));
        assert!(
            !tree.generations.contains_key("hidden"),
            "移除父子树时必须清掉逻辑隐藏后代的 generation 映射"
        );
        assert!(
            !tree.pending_semantic.contains("hidden"),
            "逻辑隐藏后代不得留下悬空语义基线"
        );
    }

    fn counter() -> Counter {
        Rc::new(Cell::new(0))
    }

    fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
        if let Some(message) = payload.downcast_ref::<String>() {
            message.clone()
        } else if let Some(message) = payload.downcast_ref::<&'static str>() {
            (*message).to_string()
        } else {
            "<non-string panic payload>".to_string()
        }
    }

    fn duplicate_root(mounts: Counter) -> Box<dyn Widget> {
        let root = AuditNode::new("dup-b").mount_counter(Rc::clone(&mounts));
        Box::new(
            root.child(Box::new(
                AuditNode::new("dup-a").mount_counter(Rc::clone(&mounts)),
            ))
            .child(Box::new(
                AuditNode::new("dup-b").mount_counter(Rc::clone(&mounts)),
            ))
            .child(Box::new(
                AuditNode::new("dup-a").mount_counter(Rc::clone(&mounts)),
            )),
        )
    }

    fn simple_tree() -> UiTree {
        let root = AuditNode::new("root").child(Box::new(
            AuditNode::new("child")
                .preferred(Size::new(120.0, 30.0))
                .focusable(),
        ));
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(400.0, 300.0), &Metrics);
        tree
    }

    struct ReplacementFixture {
        tree: UiTree,
        old_unmounts: Counter,
        popup_unmounts: Counter,
    }

    fn replacement_fixture(popup_focus: bool) -> ReplacementFixture {
        let old_unmounts = counter();
        let popup_unmounts = counter();
        let root = AuditNode::new("root")
            .unmount_counter(Rc::clone(&old_unmounts))
            .child(Box::new(
                AuditNode::new("old-focus")
                    .preferred(Size::new(120.0, 24.0))
                    .focusable()
                    .unmount_counter(Rc::clone(&old_unmounts)),
            ));
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(400.0, 300.0), &Metrics);

        let popup = AuditNode::new("popup")
            .unmount_counter(Rc::clone(&popup_unmounts))
            .child(Box::new(
                AuditNode::new("popup-focus")
                    .preferred(Size::new(90.0, 20.0))
                    .focusable()
                    .unmount_counter(Rc::clone(&popup_unmounts)),
            ));
        assert!(tree.open_popup(Box::new(popup), Rect::new(20.0, 20.0, 120.0, 60.0)));
        tree.layout(Size::new(400.0, 300.0), &Metrics);

        let focus_id = if popup_focus {
            "popup-focus"
        } else {
            "old-focus"
        };
        tree.set_focus(Some(focus_id.to_string()))
            .expect("fixture focus target");
        tree.captures.push(CaptureState {
            owner: CaptureOwner::Main,
            target: "old-focus".to_string(),
            path: tree.find_path("old-focus").expect("capture path"),
            button: None,
            pointer: PointerId::new(7),
            kind: PointerKind::Mouse,
        });
        tree.layout(Size::new(400.0, 300.0), &Metrics);
        assert!(
            tree.layout_stats().skipped,
            "fixture layout must be settled"
        );
        assert_eq!(tree.debug_verify_invariants(), Ok(()));
        tree.dirty.clear();
        ReplacementFixture {
            tree,
            old_unmounts,
            popup_unmounts,
        }
    }

    #[derive(Debug, PartialEq)]
    struct PreservedState {
        root_id: String,
        focus: Option<String>,
        focus_path: Option<Vec<usize>>,
        popup_ids: Vec<String>,
        popup_rect: Option<Rect>,
        root_rect: Option<Rect>,
        old_focus_rect: Option<Rect>,
        captures: Vec<(CaptureOwner, String, Vec<usize>)>,
        layout_requested: bool,
        layout_skipped: bool,
        dirty_full: bool,
        dirty_rects: Vec<Rect>,
    }

    fn preserved_state(tree: &UiTree) -> PreservedState {
        PreservedState {
            root_id: tree.root().id().to_string(),
            focus: tree.focus().map(str::to_string),
            focus_path: tree.focus_path.clone(),
            popup_ids: tree
                .popups()
                .iter()
                .map(|popup| popup.id().to_string())
                .collect(),
            popup_rect: tree.popup_rect("popup"),
            root_rect: tree.rect_of("root"),
            old_focus_rect: tree.rect_of("old-focus"),
            captures: tree
                .captures
                .iter()
                .map(|capture| {
                    (
                        capture.owner.clone(),
                        capture.target.clone(),
                        capture.path.clone(),
                    )
                })
                .collect(),
            layout_requested: tree.layout_requested,
            layout_skipped: tree.layout_stats().skipped,
            dirty_full: tree.dirty().is_full(),
            dirty_rects: tree.dirty().rects().to_vec(),
        }
    }

    fn expected_duplicate_ids() -> Vec<String> {
        vec!["dup-b".to_string(), "dup-a".to_string()]
    }

    #[test]
    fn try_new_reports_duplicates_before_any_mount() {
        let mounts = counter();
        let error = match UiTree::try_new(duplicate_root(Rc::clone(&mounts))) {
            Ok(_) => panic!("duplicate ids must be rejected"),
            Err(error) => error,
        };
        assert_eq!(error.ids(), expected_duplicate_ids().as_slice());
        assert_eq!(error.clone().into_ids(), expected_duplicate_ids());
        assert_eq!(error.to_string(), "duplicate widget ids: `dup-b`, `dup-a`");
        assert_eq!(mounts.get(), 0, "rejected trees must not mount any widget");

        let panic_mounts = counter();
        let panic = catch_unwind(AssertUnwindSafe(|| {
            let _tree = UiTree::new(duplicate_root(Rc::clone(&panic_mounts)));
        }))
        .expect_err("UiTree::new must fail fast on duplicate ids");
        assert_eq!(
            panic_mounts.get(),
            0,
            "panicking constructor must validate before mounting"
        );
        let message = panic_message(panic);
        assert!(message.contains("UiTree::new"), "{message}");
        assert!(
            message.contains("duplicate widget ids: `dup-b`, `dup-a`"),
            "{message}"
        );

        let ok_mounts = counter();
        let tree = match UiTree::try_new(Box::new(
            AuditNode::new("root").mount_counter(Rc::clone(&ok_mounts)),
        )) {
            Ok(tree) => tree,
            Err(error) => panic!("unexpected duplicate ids: {error}"),
        };
        assert_eq!(ok_mounts.get(), 1);
        assert_eq!(tree.root().id(), "root");
    }

    #[test]
    fn try_replace_root_rejects_duplicates_before_teardown() {
        let ReplacementFixture {
            mut tree,
            old_unmounts,
            popup_unmounts,
        } = replacement_fixture(false);
        let before = preserved_state(&tree);
        let new_mounts = counter();

        let error = match tree.try_replace_root(duplicate_root(Rc::clone(&new_mounts))) {
            Ok(_) => panic!("duplicate ids must be rejected"),
            Err(error) => error,
        };
        assert_eq!(error.ids(), expected_duplicate_ids().as_slice());
        assert_eq!(new_mounts.get(), 0);
        assert_eq!(old_unmounts.get(), 0, "old tree must not unmount");
        assert_eq!(popup_unmounts.get(), 0, "old popup must not unmount");
        assert_eq!(preserved_state(&tree), before);
        assert_eq!(tree.debug_verify_invariants(), Ok(()));

        tree.layout(Size::new(400.0, 300.0), &Metrics);
        assert!(
            tree.layout_stats().skipped,
            "failed replacement must not invalidate the old layout cache"
        );
    }

    #[test]
    fn try_replace_root_with_state_rejects_duplicates_before_restore() {
        let ReplacementFixture {
            mut tree,
            old_unmounts,
            popup_unmounts,
        } = replacement_fixture(true);
        let before = preserved_state(&tree);
        let new_mounts = counter();
        let mut states = WidgetStateMap::new();
        states.insert("old-focus".to_string(), Box::new(99i32));
        states.insert("popup-focus".to_string(), Box::new(7i32));

        let error = match tree
            .try_replace_root_with_widget_states(duplicate_root(Rc::clone(&new_mounts)), states)
        {
            Ok(_) => panic!("duplicate ids must be rejected"),
            Err(error) => error,
        };
        assert_eq!(error.ids(), expected_duplicate_ids().as_slice());
        assert_eq!(new_mounts.get(), 0);
        assert_eq!(old_unmounts.get(), 0, "old tree must not unmount");
        assert_eq!(popup_unmounts.get(), 0, "old popup must not unmount");
        assert_eq!(tree.focus(), Some("popup-focus"));
        assert_eq!(preserved_state(&tree), before);
        assert_eq!(tree.debug_verify_invariants(), Ok(()));

        tree.layout(Size::new(400.0, 300.0), &Metrics);
        assert!(
            tree.layout_stats().skipped,
            "failed stateful replacement must leave the old layout cache untouched"
        );
    }

    #[test]
    fn panicking_replacement_wrappers_keep_old_tree_and_popup_intact() {
        let ReplacementFixture {
            mut tree,
            old_unmounts,
            popup_unmounts,
        } = replacement_fixture(false);
        let before = preserved_state(&tree);

        let new_mounts = counter();
        let panic = catch_unwind(AssertUnwindSafe(|| {
            let _ = tree.replace_root(duplicate_root(Rc::clone(&new_mounts)));
        }))
        .expect_err("replace_root must panic on duplicate ids");
        let message = panic_message(panic);
        assert!(message.contains("UiTree::replace_root"), "{message}");
        assert!(
            message.contains("duplicate widget ids: `dup-b`, `dup-a`"),
            "{message}"
        );
        assert_eq!(new_mounts.get(), 0);
        assert_eq!(old_unmounts.get(), 0);
        assert_eq!(popup_unmounts.get(), 0);
        assert_eq!(preserved_state(&tree), before);

        let new_mounts = counter();
        let mut states = WidgetStateMap::new();
        states.insert("old-focus".to_string(), Box::new(42i32));
        let panic = catch_unwind(AssertUnwindSafe(|| {
            let _ = tree
                .replace_root_with_widget_states(duplicate_root(Rc::clone(&new_mounts)), states);
        }))
        .expect_err("replace_root_with_widget_states must panic on duplicate ids");
        let message = panic_message(panic);
        assert!(
            message.contains("UiTree::replace_root_with_widget_states"),
            "{message}"
        );
        assert!(
            message.contains("duplicate widget ids: `dup-b`, `dup-a`"),
            "{message}"
        );
        assert_eq!(new_mounts.get(), 0);
        assert_eq!(old_unmounts.get(), 0);
        assert_eq!(popup_unmounts.get(), 0);
        assert_eq!(preserved_state(&tree), before);
        assert_eq!(tree.debug_verify_invariants(), Ok(()));
    }

    #[test]
    fn with_node_mut_invalidates_layout_dirty_and_descendant_caches() {
        let leaf_measures = counter();
        let root = AuditNode::new("root").child(Box::new(
            AuditNode::new("panel").child(Box::new(
                AuditNode::new("leaf")
                    .preferred(Size::new(60.0, 20.0))
                    .measure_counter(Rc::clone(&leaf_measures)),
            )),
        ));
        let mut tree = UiTree::new(Box::new(root));
        let viewport = Size::new(400.0, 300.0);
        tree.layout(viewport, &Metrics);
        tree.layout(viewport, &Metrics);
        assert!(tree.layout_stats().skipped);
        assert_eq!(leaf_measures.get(), 1);
        tree.dirty.clear();

        assert!(tree.with_node_mut("panel", &mut |widget| {
            let panel = widget
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<AuditNode>())
                .expect("panel node");
            let leaf = panel.kids[0]
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<AuditNode>())
                .expect("leaf node");
            leaf.preferred = Size::new(140.0, 36.0);
        }));
        assert!(tree.layout_requested);
        assert!(tree.dirty.is_full());
        assert_eq!(
            tree.rect_of("leaf").expect("old leaf rect").size(),
            Size::new(60.0, 20.0)
        );

        tree.layout(viewport, &Metrics);
        assert!(!tree.layout_stats().skipped);
        assert_eq!(leaf_measures.get(), 2);
        assert_eq!(
            tree.rect_of("leaf").expect("new leaf rect").size(),
            Size::new(140.0, 36.0)
        );
        assert_eq!(tree.debug_verify_invariants(), Ok(()));
    }

    fn set_audit_selected(widget: &mut dyn Widget, selected: bool) {
        let node = widget
            .as_any_mut()
            .and_then(|any| any.downcast_mut::<AuditNode>())
            .expect("AuditNode target");
        node.selected = selected;
    }

    #[test]
    fn with_node_state_mut_locally_marks_dirty_and_refreshes_semantics_without_layout() {
        let leaf_measures = counter();
        let root = AuditNode::new("root")
            .child(Box::new(
                AuditNode::new("state-node")
                    .preferred(Size::new(60.0, 20.0))
                    .measure_counter(Rc::clone(&leaf_measures)),
            ))
            .child(Box::new(
                AuditNode::new("other").preferred(Size::new(60.0, 20.0)),
            ));
        let mut tree = UiTree::new(Box::new(root));
        let viewport = Size::new(400.0, 300.0);
        tree.layout(viewport, &Metrics);
        tree.layout(viewport, &Metrics);
        assert!(tree.layout_stats().skipped);
        assert_eq!(leaf_measures.get(), 1);
        let target_rect = tree.rect_of("state-node").expect("state node rect");
        let other_rect = tree.rect_of("other").expect("other node rect");
        assert!(!target_rect.is_empty());
        assert!(!other_rect.is_empty());
        let before_rev = tree.effective_revision("state-node");
        tree.dirty.clear();

        assert!(tree.with_node_state_mut("state-node", &mut |widget| {
            set_audit_selected(widget, true);
        }));
        assert!(!tree.layout_requested, "仅状态变化不得请求下一次重新布局");
        assert!(!tree.dirty.is_full());
        assert_eq!(tree.dirty.len(), 1);
        assert!(
            tree.dirty.intersects(target_rect),
            "目标节点矩形必须进入局部脏区"
        );
        assert!(
            !tree.dirty.intersects(other_rect),
            "相邻兄弟不应被单节点状态变化标脏"
        );
        assert_eq!(
            tree.effective_revision("state-node"),
            before_rev + 1,
            "无布局路径也必须立即推进语义 revision"
        );
        let semantics = tree
            .node_semantics("state-node")
            .expect("visible state-node semantics");
        assert_eq!(
            semantics
                .state
                .get("selected")
                .and_then(crate::json::Json::as_bool),
            Some(true)
        );

        tree.layout(viewport, &Metrics);
        assert!(
            tree.layout_stats().skipped,
            "状态事务后调用 layout 仍应命中既有布局缓存"
        );
        assert_eq!(leaf_measures.get(), 1, "不得重新 measure 目标节点");
        assert_eq!(
            tree.rect_of("state-node"),
            Some(target_rect),
            "几何必须保持不变"
        );

        assert!(tree.with_node_state_mut("state-node", &mut |widget| {
            set_audit_selected(widget, false);
        }));
        assert_eq!(
            tree.effective_revision("state-node"),
            before_rev + 2,
            "每次可见语义变化都应推进一次 revision"
        );
        assert_eq!(
            tree.node_semantics("state-node")
                .expect("state-node semantics after toggle")
                .state
                .get("selected")
                .and_then(crate::json::Json::as_bool),
            Some(false)
        );
        assert_eq!(tree.debug_verify_invariants(), Ok(()));
    }

    #[test]
    fn with_node_state_mut_unindexed_target_and_missing_id_are_conservative() {
        let hidden = AuditNode::new("hidden")
            .preferred(Size::new(60.0, 20.0))
            .selected(false);
        let mut hidden = hidden;
        hidden.visibility = Visibility::Hidden;
        let root = AuditNode::new("root").child(Box::new(hidden));
        let mut tree = UiTree::new(Box::new(root));
        let viewport = Size::new(400.0, 300.0);
        tree.layout(viewport, &Metrics);
        assert!(tree.rect_of("hidden").is_none());
        tree.dirty.clear();

        assert!(tree.with_node_state_mut("hidden", &mut |widget| {
            set_audit_selected(widget, true);
        }));
        assert!(!tree.layout_requested);
        assert!(
            tree.dirty.is_full(),
            "不可见/未索引目标缺少可靠局部矩形时必须保守整窗标脏"
        );
        assert_eq!(
            tree.effective_revision("hidden"),
            0,
            "隐藏节点不进入语义树，首帧不应伪造 revision"
        );

        tree.dirty.clear();
        assert!(
            !tree.with_node_state_mut("missing", &mut |widget| {
                set_audit_selected(widget, true);
            }),
            "不存在 id 必须返回 false"
        );
        assert!(tree.dirty.is_empty());
        assert!(!tree.layout_requested);
        assert_eq!(tree.debug_verify_invariants(), Ok(()));
    }

    #[test]
    fn with_popup_mut_invalidates_popup_subtree_caches() {
        let popup_child_measures = counter();
        let root = AuditNode::new("root").child(Box::new(
            AuditNode::new("owner").preferred(Size::new(100.0, 30.0)),
        ));
        let popup = AuditNode::new("popup").child(Box::new(
            AuditNode::new("popup-child")
                .preferred(Size::new(50.0, 20.0))
                .measure_counter(Rc::clone(&popup_child_measures)),
        ));
        let mut tree = UiTree::new(Box::new(root));
        let viewport = Size::new(400.0, 300.0);
        tree.layout(viewport, &Metrics);
        assert!(tree.open_popup(Box::new(popup), Rect::new(10.0, 10.0, 100.0, 30.0)));
        tree.layout(viewport, &Metrics);
        tree.layout(viewport, &Metrics);
        assert_eq!(popup_child_measures.get(), 1);
        assert_eq!(
            tree.popup_rect("popup").expect("popup rect").size(),
            Size::new(80.0, 20.0)
        );
        tree.dirty.clear();

        assert!(tree.with_popup_mut("popup", &mut |widget| {
            let popup = widget
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<AuditNode>())
                .expect("popup node");
            let child = popup.kids[0]
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<AuditNode>())
                .expect("popup child node");
            child.preferred = Size::new(160.0, 44.0);
        }));
        assert!(tree.layout_requested);
        assert!(tree.dirty.is_full());

        tree.layout(viewport, &Metrics);
        assert_eq!(popup_child_measures.get(), 2);
        assert_eq!(
            tree.popup_rect("popup").expect("grown popup rect").size(),
            Size::new(160.0, 44.0)
        );
        assert_eq!(tree.debug_verify_invariants(), Ok(()));
    }

    #[test]
    fn with_popup_state_mut_updates_popup_semantics_without_layout_or_full_dirty() {
        let popup_child_measures = counter();
        let root = AuditNode::new("root").child(Box::new(
            AuditNode::new("owner").preferred(Size::new(100.0, 30.0)),
        ));
        let popup = AuditNode::new("popup").selected(false).child(Box::new(
            AuditNode::new("popup-child")
                .preferred(Size::new(50.0, 20.0))
                .measure_counter(Rc::clone(&popup_child_measures)),
        ));
        let mut tree = UiTree::new(Box::new(root));
        let viewport = Size::new(400.0, 300.0);
        tree.layout(viewport, &Metrics);
        assert!(tree.open_popup(Box::new(popup), Rect::new(10.0, 10.0, 100.0, 30.0)));
        tree.layout(viewport, &Metrics);
        tree.layout(viewport, &Metrics);
        assert_eq!(popup_child_measures.get(), 1);
        let popup_rect = tree.popup_rect("popup").expect("popup rect");
        let before_rev = tree.effective_revision("popup");
        tree.dirty.clear();

        assert!(tree.with_popup_state_mut("popup", &mut |widget| {
            set_audit_selected(widget, true);
        }));
        assert!(!tree.layout_requested);
        assert!(!tree.dirty.is_full());
        assert_eq!(tree.dirty.len(), 1);
        assert!(tree.dirty.intersects(popup_rect));
        assert_eq!(
            tree.effective_revision("popup"),
            before_rev + 1,
            "浮层打开时必须建立 generation 与语义基线，使首次状态变化可推进 revision"
        );
        assert_eq!(
            tree.node_semantics("popup")
                .expect("popup semantics")
                .state
                .get("selected")
                .and_then(crate::json::Json::as_bool),
            Some(true)
        );

        tree.layout(viewport, &Metrics);
        assert!(tree.layout_stats().skipped);
        assert_eq!(popup_child_measures.get(), 1);
        assert_eq!(tree.popup_rect("popup"), Some(popup_rect));
        assert_eq!(tree.debug_verify_invariants(), Ok(()));
    }

    #[test]
    fn with_popup_state_mut_native_popup_falls_back_to_full_dirty() {
        let mut tree = UiTree::new(Box::new(
            AuditNode::new("root").preferred(Size::new(200.0, 100.0)),
        ));
        tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
        assert!(tree.open_popup(
            Box::new(
                AuditNode::new("native-popup")
                    .preferred(Size::new(120.0, 60.0))
                    .selected(false),
            ),
            Rect::new(190.0, 90.0, 10.0, 10.0),
        ));
        let viewport = Size::new(200.0, 100.0);
        tree.layout(viewport, &Metrics);
        assert!(tree.popups()[0].is_native());
        let before_rev = tree.effective_revision("native-popup");
        tree.dirty.clear();

        assert!(tree.with_popup_state_mut("native-popup", &mut |widget| {
            set_audit_selected(widget, true);
        }));
        assert!(!tree.layout_requested);
        assert!(
            tree.dirty.is_full(),
            "原生浮层可能位于主窗口视口之外，必须整窗标脏以唤醒宿主帧"
        );
        assert_eq!(tree.effective_revision("native-popup"), before_rev + 1);
        assert_eq!(tree.debug_verify_invariants(), Ok(()));
    }

    #[cfg(debug_assertions)]
    #[test]
    fn with_node_mut_debug_guard_rejects_structural_escape() {
        let mut tree = simple_tree();
        let panic = catch_unwind(AssertUnwindSafe(|| {
            let _ = tree.with_node_mut("root", &mut |widget| {
                let root = widget
                    .as_any_mut()
                    .and_then(|any| any.downcast_mut::<AuditNode>())
                    .expect("root node");
                root.kids.push(Box::new(AuditNode::new("extra")));
            });
        }))
        .expect_err("structural escape through with_node_mut must be rejected");
        let message = panic_message(panic);
        assert!(
            message.contains(
                "UiTree::with_node_mut callback must not change widget ids or child structure"
            ),
            "{message}"
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn with_node_state_mut_debug_guard_rejects_layout_and_visibility_escape() {
        let mut tree = simple_tree();
        let panic = catch_unwind(AssertUnwindSafe(|| {
            let _ = tree.with_node_state_mut("child", &mut |widget| {
                let child = widget
                    .as_any_mut()
                    .and_then(|any| any.downcast_mut::<AuditNode>())
                    .expect("child node");
                child.layout_extra += 1;
            });
        }))
        .expect_err("layout-version change through with_node_state_mut must be rejected");
        let message = panic_message(panic);
        assert!(
            message.contains(
                "UiTree::with_node_state_mut callback must not change widget ids, child structure, \
                 layout version, or layout/index-affecting attributes"
            ),
            "{message}"
        );

        let mut tree = simple_tree();
        let panic = catch_unwind(AssertUnwindSafe(|| {
            let _ = tree.with_node_state_mut("child", &mut |widget| {
                let child = widget
                    .as_any_mut()
                    .and_then(|any| any.downcast_mut::<AuditNode>())
                    .expect("child node");
                child.visibility = Visibility::Hidden;
            });
        }))
        .expect_err("visibility change through with_node_state_mut must be rejected");
        let message = panic_message(panic);
        assert!(
            message.contains("with_node_state_mut callback must not change widget ids"),
            "{message}"
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn with_popup_state_mut_debug_guard_rejects_structural_escape() {
        let mut tree = UiTree::new(Box::new(AuditNode::new("root")));
        let viewport = Size::new(400.0, 300.0);
        tree.layout(viewport, &Metrics);
        assert!(tree.open_popup(
            Box::new(AuditNode::new("popup").selected(false)),
            Rect::new(10.0, 10.0, 80.0, 20.0)
        ));
        tree.layout(viewport, &Metrics);

        let panic = catch_unwind(AssertUnwindSafe(|| {
            let _ = tree.with_popup_state_mut("popup", &mut |widget| {
                let popup = widget
                    .as_any_mut()
                    .and_then(|any| any.downcast_mut::<AuditNode>())
                    .expect("popup node");
                popup.kids.push(Box::new(AuditNode::new("extra")));
            });
        }))
        .expect_err("structural escape through with_popup_state_mut must be rejected");
        let message = panic_message(panic);
        assert!(
            message.contains("UiTree::with_popup_state_mut callback must not change widget ids"),
            "{message}"
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn with_popup_mut_debug_guard_rejects_structural_escape() {
        let mut tree = UiTree::new(Box::new(AuditNode::new("root")));
        let viewport = Size::new(400.0, 300.0);
        tree.layout(viewport, &Metrics);
        assert!(tree.open_popup(
            Box::new(AuditNode::new("popup")),
            Rect::new(10.0, 10.0, 80.0, 20.0)
        ));
        tree.layout(viewport, &Metrics);

        let panic = catch_unwind(AssertUnwindSafe(|| {
            let _ = tree.with_popup_mut("popup", &mut |widget| {
                let popup = widget
                    .as_any_mut()
                    .and_then(|any| any.downcast_mut::<AuditNode>())
                    .expect("popup node");
                popup.kids.push(Box::new(AuditNode::new("extra")));
            });
        }))
        .expect_err("structural escape through with_popup_mut must be rejected");
        let message = panic_message(panic);
        assert!(
            message.contains(
                "UiTree::with_popup_mut callback must not change widget ids or child structure"
            ),
            "{message}"
        );
    }

    #[test]
    fn debug_verify_invariants_detects_duplicate_ids_and_stale_index() {
        let mut tree = simple_tree();
        let capture_path = tree.find_path("child").expect("child path");
        tree.set_focus(Some("child".to_string()))
            .expect("focus child");
        tree.captures.push(CaptureState {
            owner: CaptureOwner::Main,
            target: "child".to_string(),
            path: capture_path,
            button: None,
            pointer: PointerId::new(3),
            kind: PointerKind::Mouse,
        });
        assert_eq!(tree.debug_verify_invariants(), Ok(()));

        {
            let root = tree
                .root_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<AuditNode>())
                .expect("root node");
            let child = root.kids[0]
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<AuditNode>())
                .expect("child node");
            child.rect = Rect::new(5.0, 5.0, 10.0, 10.0);
        }
        let errors = tree
            .debug_verify_invariants()
            .expect_err("stale node rect must be reported");
        assert!(
            errors
                .iter()
                .any(|error| error.contains("node index rect mismatch for `child`")),
            "{errors:?}"
        );

        let mut tree = simple_tree();
        {
            let root = tree
                .root_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<AuditNode>())
                .expect("root node");
            root.kids.push(Box::new(AuditNode::new("child")));
        }
        let errors = tree
            .debug_verify_invariants()
            .expect_err("duplicate ids must be reported");
        assert!(
            errors
                .iter()
                .any(|error| error.contains("duplicate widget id `child`")),
            "{errors:?}"
        );
        assert!(
            errors
                .iter()
                .any(|error| error.contains("paint_order length mismatch")),
            "{errors:?}"
        );
    }

    #[test]
    fn debug_verify_invariants_detects_bad_focus_and_capture_paths() {
        let mut tree = simple_tree();
        tree.focus = Some("ghost".to_string());
        tree.focus_path = Some(vec![0]);
        tree.captures.push(CaptureState {
            owner: CaptureOwner::Main,
            target: "child".to_string(),
            path: vec![9],
            button: None,
            pointer: PointerId::new(5),
            kind: PointerKind::Mouse,
        });
        let duplicate_capture = tree.captures[0].clone();
        tree.captures.push(duplicate_capture);

        let errors = tree
            .debug_verify_invariants()
            .expect_err("bad focus and captures must be reported");
        assert!(
            errors
                .iter()
                .any(|error| error.contains("focus target `ghost` does not resolve")),
            "{errors:?}"
        );
        assert!(
            errors
                .iter()
                .any(|error| error.contains("main-tree capture for `child`")),
            "{errors:?}"
        );
        assert!(
            errors
                .iter()
                .any(|error| error.contains("duplicate pointer capture entry")),
            "{errors:?}"
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn debug_layout_and_dispatch_checks_catch_corruption() {
        let mut tree = simple_tree();
        {
            let root = tree
                .root_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<AuditNode>())
                .expect("root node");
            root.kids.push(Box::new(AuditNode::new("child")));
        }
        let panic = catch_unwind(AssertUnwindSafe(|| {
            tree.layout(Size::new(400.0, 300.0), &Metrics);
        }))
        .expect_err("layout debug check must reject duplicate ids");
        let message = panic_message(panic);
        assert!(
            message.contains("UiTree invariant violation during layout"),
            "{message}"
        );
        assert!(message.contains("duplicate widget id `child`"), "{message}");

        let mut tree = simple_tree();
        {
            let root = tree
                .root_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<AuditNode>())
                .expect("root node");
            root.kids.push(Box::new(AuditNode::new("extra")));
        }
        tree.focus = Some("ghost".to_string());
        tree.focus_path = None;
        tree.captures.push(CaptureState {
            owner: CaptureOwner::Main,
            target: "child".to_string(),
            path: vec![9],
            button: None,
            pointer: PointerId::new(11),
            kind: PointerKind::Mouse,
        });
        assert!(!tree.layout_requested);
        let panic = catch_unwind(AssertUnwindSafe(|| {
            let _ = tree.dispatch(&UiEvent::Tick);
        }))
        .expect_err("dispatch debug check must reject structural drift");
        let message = panic_message(panic);
        assert!(
            message.contains("UiTree invariant violation during dispatch"),
            "{message}"
        );
        assert!(
            message.contains("paint_order length mismatch")
                || message.contains("node index length mismatch"),
            "{message}"
        );
        assert!(
            message.contains("focus target `ghost` does not resolve"),
            "{message}"
        );
        assert!(
            message.contains("main-tree capture for `child`"),
            "{message}"
        );
    }
}

#[cfg(test)]
mod native_popup_render_scale_tests {
    use super::*;
    use crate::layout::LayoutCache;
    use crate::widget::{Constraints, TextMetrics};
    use crate::Color;
    use std::cell::Cell;
    use std::rc::Rc;

    struct Metrics {
        scale: f32,
    }

    impl TextMetrics for Metrics {
        fn measure_text(&self, text: &str, _style: &crate::TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn line_height(&self, _style: &crate::TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            self.scale
        }
    }

    struct RecordingCtx {
        size: Size,
        scale: f32,
        fills: Vec<Rect>,
        clips: Vec<Rect>,
        animation_progress: f32,
        accept_layers: bool,
        layers: Vec<LayerSpec>,
        layer_pops: usize,
        layer_depth: usize,
        transform_pushes: usize,
    }

    impl RecordingCtx {
        fn new(width: f32, height: f32, scale: f32) -> Self {
            Self {
                size: Size::new(width, height),
                scale,
                fills: Vec::new(),
                clips: Vec::new(),
                animation_progress: 1.0,
                accept_layers: false,
                layers: Vec::new(),
                layer_pops: 0,
                layer_depth: 0,
                transform_pushes: 0,
            }
        }
    }

    impl TextMetrics for RecordingCtx {
        fn measure_text(&self, text: &str, _style: &crate::TextStyle) -> Size {
            Size::new(
                text.chars().count() as f32 * 8.0 * self.scale,
                16.0 * self.scale,
            )
        }

        fn line_height(&self, _style: &crate::TextStyle) -> f32 {
            16.0 * self.scale
        }

        fn scale(&self) -> f32 {
            self.scale
        }
    }

    impl RenderCtx for RecordingCtx {
        fn size(&self) -> Size {
            self.size
        }

        fn fill_rect(&mut self, rect: Rect, _color: Color) {
            self.fills.push(rect);
        }

        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

        fn draw_text(&mut self, origin: Pos, _text: &str, _style: &crate::TextStyle) -> f32 {
            origin.x
        }

        fn push_clip(&mut self, rect: Rect) {
            self.clips.push(rect);
        }

        fn pop_clip(&mut self) {
            self.clips.pop();
        }

        fn animation(&self, _key: u64) -> f32 {
            self.animation_progress
        }

        fn push_transform(&mut self, _origin: Pos, _scale: f32) {
            self.transform_pushes += 1;
        }

        fn push_layer_spec(&mut self, spec: LayerSpec) -> bool {
            self.layers.push(spec);
            if self.accept_layers {
                self.layer_depth += 1;
                true
            } else {
                false
            }
        }

        fn pop_layer(&mut self) {
            self.layer_pops += 1;
            self.layer_depth = self.layer_depth.saturating_sub(1);
        }
    }

    struct FixedRoot {
        size: Size,
        rect: Rect,
    }

    impl Widget for FixedRoot {
        fn id(&self) -> &str {
            "root"
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(self.size)
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    struct PopupProbe {
        size: Size,
        rect: Rect,
        scale: f32,
        rendered: Rc<Cell<Option<(Rect, f32)>>>,
        arranged: Rc<Cell<Option<(Rect, f32)>>>,
    }

    impl Widget for PopupProbe {
        fn id(&self) -> &str {
            "popup"
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(self.size)
        }

        fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
            self.scale = metrics.scale();
            self.arranged.set(Some((rect, self.scale)));
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn render(&mut self, ctx: &mut dyn RenderCtx) {
            self.rendered.set(Some((self.rect, self.scale)));
            ctx.fill_rect(self.rect, crate::Color::rgba(0.1, 0.2, 0.3, 1.0));
        }
    }

    fn native_popup_tree(
        rendered: Rc<Cell<Option<(Rect, f32)>>>,
        arranged: Rc<Cell<Option<(Rect, f32)>>>,
    ) -> UiTree {
        let mut tree = UiTree::new(Box::new(FixedRoot {
            size: Size::new(200.0, 100.0),
            rect: Rect::ZERO,
        }));
        tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
        let opened = tree.open_popup(
            Box::new(PopupProbe {
                size: Size::new(120.0, 60.0),
                rect: Rect::ZERO,
                scale: 1.0,
                rendered,
                arranged,
            }),
            Rect::new(190.0, 90.0, 10.0, 10.0),
        );
        assert!(opened, "原生弹层测试夹具必须能打开");
        tree.layout(Size::new(200.0, 100.0), &Metrics { scale: 1.0 });
        assert!(tree.popups()[0].is_native(), "越界弹层应被选为原生宿主");
        tree
    }

    #[test]
    fn render_native_popup_uses_full_surface_size_at_surface_scale() {
        let rendered = Rc::new(Cell::new(None));
        let arranged = Rc::new(Cell::new(None));
        let mut tree = native_popup_tree(Rc::clone(&rendered), Rc::clone(&arranged));
        let global_rect = tree.popup_rect("popup").expect("弹层矩形");
        assert_eq!(global_rect, Rect::new(190.0, 100.0, 120.0, 60.0));
        let main_metrics = Metrics { scale: 1.0 };

        let mut ctx = RecordingCtx::new(240.0, 120.0, 2.0);
        assert!(tree.render_native_popup_with_metrics("popup", &mut ctx, &main_metrics));
        assert_eq!(
            rendered.get(),
            Some((Rect::new(0.0, 0.0, 240.0, 120.0), 2.0)),
            "独立弹层必须按实际表面物理尺寸和表面 DPI 重排并绘制"
        );
        assert_eq!(
            ctx.fills,
            vec![Rect::new(0.0, 0.0, 240.0, 120.0)],
            "弹层背景必须铺满整个目标表面缓冲"
        );
        assert_eq!(
            tree.popups()[0].widget().rect(),
            global_rect,
            "渲染后必须恢复主树全局矩形，不能污染命中与语义"
        );
        assert_eq!(
            arranged.get(),
            Some((global_rect, 1.0)),
            "渲染后必须用主窗口度量恢复子树布局，下一帧布局缓存不能沿用表面缩放"
        );
    }

    #[test]
    fn render_native_popup_rejects_empty_surface_without_mutation() {
        let rendered = Rc::new(Cell::new(None));
        let arranged = Rc::new(Cell::new(None));
        let mut tree = native_popup_tree(Rc::clone(&rendered), Rc::clone(&arranged));
        let before = tree.popups()[0].widget().rect();
        let main_metrics = Metrics { scale: 1.0 };
        let mut ctx = RecordingCtx::new(0.0, 120.0, 2.0);
        assert!(!tree.render_native_popup_with_metrics("popup", &mut ctx, &main_metrics));
        assert_eq!(rendered.get(), None);
        assert_eq!(tree.popups()[0].widget().rect(), before);
    }

    #[test]
    fn render_native_popup_transition_uses_surface_layer_and_anchor() {
        let rendered = Rc::new(Cell::new(None));
        let arranged = Rc::new(Cell::new(None));
        let mut tree = native_popup_tree(Rc::clone(&rendered), Rc::clone(&arranged));
        let main_metrics = Metrics { scale: 1.0 };
        let surface = Rect::new(0.0, 0.0, 240.0, 120.0);

        let mut ctx = RecordingCtx::new(240.0, 120.0, 2.0);
        ctx.animation_progress = 0.5;
        ctx.accept_layers = true;
        assert!(tree.render_native_popup_with_metrics("popup", &mut ctx, &main_metrics));

        assert_eq!(ctx.layers.len(), 1, "原生弹层过渡应请求一个隔离图层");
        let spec = ctx.layers[0];
        assert_eq!(spec.bounds, surface, "图层边界必须是宿主表面的局域范围");
        assert_eq!(spec.opacity, 0.5);
        let expected_scale = 0.8 + 0.2 * 0.5;
        assert_eq!(
            spec.transform,
            Some(Affine2D::uniform_scale_about(
                Pos::new(surface.x + surface.w * 0.5, surface.y + surface.h * 0.5),
                expected_scale
            )),
            "缩放必须围绕宿主表面中心，与窗口内弹层语义一致"
        );
        assert_eq!(ctx.layer_pops, 1, "图层弹出必须配对");
        assert_eq!(ctx.layer_depth, 0);
        assert_eq!(ctx.transform_pushes, 0, "图层路径不得叠加旧变换");
        assert_eq!(ctx.fills, vec![surface], "图层路径不得再叠加旧背景膜");
    }
}
