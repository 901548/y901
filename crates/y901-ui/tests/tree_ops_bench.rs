//! 10k/50k 节点树的交互与语义遍历性能基准。
//!
//! 跑法：
//! ```text
//! cargo test -p y901-ui --release --test tree_ops_bench -- --include-ignored --nocapture
//! Y901_PERF_GATE=1 cargo test -p y901-ui --release --test tree_ops_bench -- --include-ignored --nocapture
//! ```
//!
//! 计时只覆盖被测操作；建树、布局和探针定位都在计时外。

use std::hint::black_box;
use std::time::Instant;

use y901_ui::layout::LayoutCache;
use y901_ui::{
    Constraints, Flex, Pos, Rect, RenderCtx, Role, Semantics, Size, TextMetrics, TextStyle, UiTree,
    Widget,
};

const HIT_ROUNDS: usize = 32;
const HIT_PROBES: usize = 16;
const FOCUS_STEPS: usize = 512;
const DEBUG_LIMIT_SCALE: f64 = 20.0;

struct Mono;

impl TextMetrics for Mono {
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

struct Leaf {
    id: String,
    label: String,
    rect: Rect,
}

impl Leaf {
    fn new(index: usize) -> Self {
        Self {
            id: format!("item{index}"),
            label: format!("item {index}"),
            rect: Rect::ZERO,
        }
    }
}

impl Widget for Leaf {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        Role::LIST_ITEM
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
        constraints.constrain(Size::new(12.0, 8.0))
    }

    fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

    fn semantics(&self) -> Semantics {
        Semantics::default().exposed(true).label(self.label.clone())
    }
}

fn build_tree(leaves: usize) -> UiTree {
    let mut root = Flex::column("tree-ops-root").gap(1.0);
    for index in 0..leaves {
        root.push_boxed(Box::new(Leaf::new(index)));
    }
    let mut tree = UiTree::new(Box::new(root));
    let viewport = Size::new(4096.0, leaves as f32 * 10.0 + 16.0);
    tree.layout(viewport, &Mono);
    tree
}

fn count_widgets(node: &dyn Widget) -> usize {
    1 + node
        .children()
        .iter()
        .map(|child| count_widgets(child.as_ref()))
        .sum::<usize>()
}

fn probe_positions(tree: &UiTree, leaves: usize) -> Vec<Pos> {
    let children = tree.root().children();
    assert_eq!(children.len(), leaves);

    let mut probes = Vec::with_capacity(HIT_PROBES);
    for probe in 0..HIT_PROBES {
        let index = probe * (leaves - 1) / (HIT_PROBES - 1);
        let child = &children[index];
        let rect = child.rect();
        assert!(
            rect.w > 0.0 && rect.h > 0.0,
            "节点 {} 未完成布局：{rect:?}",
            child.id()
        );
        let pos = Pos::new(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
        assert_eq!(
            tree.hit_test(pos).as_deref(),
            Some(child.id()),
            "探针没有命中预期叶子"
        );
        probes.push(pos);
    }
    probes
}

fn avg_and_worst(samples: &[f64]) -> (f64, f64) {
    let total = samples.iter().sum::<f64>();
    let worst = samples.iter().copied().fold(0.0, f64::max);
    (total / samples.len() as f64, worst)
}

fn gate_enabled() -> bool {
    std::env::var("Y901_PERF_GATE").as_deref() == Ok("1")
}

fn effective_limit(limit_us: f64) -> f64 {
    if cfg!(debug_assertions) {
        limit_us * DEBUG_LIMIT_SCALE
    } else {
        limit_us
    }
}

fn check_budget(label: &str, actual_us: f64, limit_us: f64) {
    let limit_us = effective_limit(limit_us);
    if gate_enabled() {
        assert!(
            actual_us <= limit_us,
            "{label} 超时：{actual_us:.1}us > {limit_us:.1}us"
        );
    } else if actual_us > limit_us {
        eprintln!(
            "[tree-ops] 注意：{label} 为 {actual_us:.1}us，超过预算 {limit_us:.1}us；\
             未设 Y901_PERF_GATE=1 故不算失败"
        );
    }
}

#[derive(Clone, Copy)]
struct Budget {
    hit_total_us: f64,
    focus_total_us: f64,
    semantics_avg_us: f64,
    semantics_worst_us: f64,
    rev_avg_us: f64,
    rev_worst_us: f64,
}

// 2026-12-07 release 实测：hit 1.7ms、focus 4.3ms、snapshot avg 16.4ms、
// snapshot worst 16.7ms、rev avg 0.63ms、rev worst 0.66ms。
const BUDGET_10K: Budget = Budget {
    hit_total_us: 10_000.0,
    focus_total_us: 25_000.0,
    semantics_avg_us: 80_000.0,
    semantics_worst_us: 90_000.0,
    rev_avg_us: 4_000.0,
    rev_worst_us: 5_000.0,
};

// 2026-12-07 release 实测：hit 23.5ms、focus 7.5ms、snapshot avg 136.7ms、
// snapshot worst 145.6ms、rev avg 5.8ms、rev worst 9.3ms。
const BUDGET_50K: Budget = Budget {
    hit_total_us: 120_000.0,
    focus_total_us: 40_000.0,
    semantics_avg_us: 700_000.0,
    semantics_worst_us: 750_000.0,
    rev_avg_us: 30_000.0,
    rev_worst_us: 45_000.0,
};

fn run_case(leaves: usize, budget: Budget) {
    let mut tree = build_tree(leaves);
    let widgets = count_widgets(tree.root());
    assert_eq!(widgets, leaves + 1);
    assert_eq!(tree.focus_order_len(), leaves);
    assert!(tree.focus().is_none());

    let probes = probe_positions(&tree, leaves);
    let hit_rounds = HIT_ROUNDS;
    let hit_start = Instant::now();
    for _ in 0..hit_rounds {
        for &pos in &probes {
            black_box(tree.hit_test(pos));
        }
    }
    let hit_total_us = hit_start.elapsed().as_secs_f64() * 1e6;
    let hit_queries = hit_rounds * probes.len();

    let focus_steps = leaves.min(FOCUS_STEPS);
    let focus_start = Instant::now();
    let mut moved = 0usize;
    for _ in 0..focus_steps {
        if tree.focus_next(1) {
            moved += 1;
        }
    }
    let focus_total_us = focus_start.elapsed().as_secs_f64() * 1e6;
    assert_eq!(moved, focus_steps, "焦点遍历提前失败");
    assert_eq!(tree.focus_order_len(), leaves);

    black_box(tree.snapshot_json());
    let semantics_rounds = if leaves >= 50_000 { 3 } else { 5 };
    let mut semantics_samples = Vec::with_capacity(semantics_rounds);
    for _ in 0..semantics_rounds {
        let start = Instant::now();
        black_box(tree.snapshot_json());
        semantics_samples.push(start.elapsed().as_secs_f64() * 1e6);
    }
    let (semantics_avg_us, semantics_worst_us) = avg_and_worst(&semantics_samples);

    assert_eq!(tree.rev_snapshot().len(), widgets);
    let rev_rounds = if leaves >= 50_000 { 5 } else { 10 };
    let mut rev_samples = Vec::with_capacity(rev_rounds);
    for _ in 0..rev_rounds {
        let start = Instant::now();
        black_box(tree.rev_snapshot());
        rev_samples.push(start.elapsed().as_secs_f64() * 1e6);
    }
    let (rev_avg_us, rev_worst_us) = avg_and_worst(&rev_samples);

    eprintln!(
        "[tree-ops] nodes={leaves} widgets={widgets} focus_order={} hit_queries={} \
         hit_us={hit_total_us:.1} hit_avg_us={:.2} focus_steps={focus_steps} \
         focus_us={focus_total_us:.1} focus_avg_us={:.2} \
         semantics_rounds={semantics_rounds} semantics_us={semantics_avg_us:.1} \
         semantics_worst_us={semantics_worst_us:.1} rev_rounds={rev_rounds} \
         rev_us={rev_avg_us:.1} rev_worst_us={rev_worst_us:.1}",
        tree.focus_order_len(),
        hit_queries,
        hit_total_us / hit_queries as f64,
        focus_total_us / focus_steps as f64,
    );
    eprintln!(
        "[tree-ops] budget nodes={leaves} hit_us<={:.0} focus_us<={:.0} \
         semantics_avg_us<={:.0} semantics_worst_us<={:.0} rev_avg_us<={:.0} \
         rev_worst_us<={:.0} debug_scale={DEBUG_LIMIT_SCALE}",
        effective_limit(budget.hit_total_us),
        effective_limit(budget.focus_total_us),
        effective_limit(budget.semantics_avg_us),
        effective_limit(budget.semantics_worst_us),
        effective_limit(budget.rev_avg_us),
        effective_limit(budget.rev_worst_us),
    );

    check_budget("hit_test", hit_total_us, budget.hit_total_us);
    check_budget("focus_next", focus_total_us, budget.focus_total_us);
    check_budget(
        "snapshot_json avg",
        semantics_avg_us,
        budget.semantics_avg_us,
    );
    check_budget(
        "snapshot_json worst",
        semantics_worst_us,
        budget.semantics_worst_us,
    );
    check_budget("rev_snapshot avg", rev_avg_us, budget.rev_avg_us);
    check_budget("rev_snapshot worst", rev_worst_us, budget.rev_worst_us);
}

#[test]
#[ignore = "性能基准：cargo test -p y901-ui --release --test tree_ops_bench -- --include-ignored --nocapture"]
fn tree_ops_10k_50k_budgets() {
    run_case(10_000, BUDGET_10K);
    run_case(50_000, BUDGET_50K);
}
