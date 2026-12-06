//! Widget id 必须在主树与所有浮层之间全局唯一。
//!
//! 主树和浮层各自维护路径/索引；同一 id 出现在两个作用域时，`find_path`、
//! `dispatch_to`、`close_popup` 与捕获归属会出现无法解释的歧义。这里锁定：
//!
//! - `add_node` / `insert_node` 拒绝与主树或浮层冲突的新子树；
//! - `open_popup` / `open_modal_popup` 拒绝与主树、其他浮层冲突，或子树内部
//!   自身重复的浮层；
//! - 关闭浮层后 id 可以安全复用；
//! - `duplicate_ids()` 能诊断通过初始根树或 `root_mut()` 绕过入口制造的冲突。

use y901_ui::layout::LayoutCache;
use y901_ui::{
    Constraints, EventCtx, EventResult, Rect, RenderCtx, Semantics, Size, TextMetrics, UiEvent,
    UiTree, Widget,
};

struct Metrics;

impl TextMetrics for Metrics {
    fn measure_text(&self, text: &str, _style: &y901_ui::TextStyle) -> Size {
        Size::new(text.chars().count() as f32 * 8.0, 16.0)
    }

    fn line_height(&self, _style: &y901_ui::TextStyle) -> f32 {
        16.0
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

struct Node {
    id: &'static str,
    rect: Rect,
    children: Vec<Box<dyn Widget>>,
}

impl Node {
    fn leaf(id: &'static str) -> Box<dyn Widget> {
        Box::new(Self {
            id,
            rect: Rect::ZERO,
            children: Vec::new(),
        })
    }

    fn branch(id: &'static str, children: Vec<Box<dyn Widget>>) -> Box<dyn Widget> {
        Box::new(Self {
            id,
            rect: Rect::ZERO,
            children,
        })
    }
}

impl Widget for Node {
    fn id(&self) -> &str {
        self.id
    }

    fn measure(
        &mut self,
        _metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut LayoutCache,
    ) -> Size {
        constraints.constrain(constraints.max)
    }

    fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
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

fn tree(children: Vec<Box<dyn Widget>>) -> UiTree {
    let mut tree = UiTree::new(Node::branch("root", children));
    tree.layout(Size::new(320.0, 200.0), &Metrics);
    tree
}

#[test]
fn popup_root_id_must_not_collide_with_main_tree() {
    let mut tree = tree(vec![Node::leaf("dup")]);
    assert!(!tree.open_popup(Node::leaf("dup"), Rect::ZERO));
    assert!(tree.duplicate_ids().is_empty());
}

#[test]
fn popup_child_id_must_not_collide_with_main_tree() {
    let mut tree = tree(vec![Node::leaf("dup")]);
    let popup = Node::branch("menu", vec![Node::leaf("dup")]);
    assert!(!tree.open_popup(popup, Rect::ZERO));
    assert!(tree.duplicate_ids().is_empty());
}

#[test]
fn popup_subtree_rejects_its_own_duplicate_ids() {
    let mut tree = tree(Vec::new());
    let popup = Node::branch("menu", vec![Node::leaf("dup"), Node::leaf("dup")]);
    assert!(!tree.open_modal_popup(popup, Rect::ZERO));
    assert!(tree.duplicate_ids().is_empty());
}

#[test]
fn popup_root_id_must_not_collide_with_an_existing_popup_child() {
    let mut tree = tree(Vec::new());
    assert!(tree.open_popup(
        Node::branch("menu-a", vec![Node::leaf("shared")]),
        Rect::ZERO
    ));
    assert!(!tree.open_popup(Node::leaf("shared"), Rect::ZERO));
    assert!(tree.duplicate_ids().is_empty());
}

#[test]
fn add_and_insert_reject_ids_owned_by_popups() {
    let mut tree = tree(Vec::new());
    assert!(tree.open_popup(Node::branch("menu", vec![Node::leaf("dup")]), Rect::ZERO));

    assert!(!tree.add_node("root", Node::leaf("dup")));
    assert!(!tree.insert_node("root", 0, Node::leaf("dup")));
    assert!(tree.duplicate_ids().is_empty());
}

#[test]
fn add_rejects_duplicate_ids_inside_the_candidate_subtree() {
    let mut tree = tree(Vec::new());
    let child = Node::branch("new", vec![Node::leaf("dup"), Node::leaf("dup")]);
    assert!(!tree.add_node("root", child));
    assert!(tree.duplicate_ids().is_empty());
}

#[test]
fn initial_tree_duplicates_are_reported() {
    let tree = tree(vec![Node::leaf("dup"), Node::leaf("dup")]);
    assert_eq!(tree.duplicate_ids(), vec!["dup".to_string()]);
}

#[test]
fn closing_a_popup_allows_its_ids_to_be_reused() {
    let mut tree = tree(Vec::new());
    assert!(tree.open_popup(Node::branch("menu", vec![Node::leaf("dup")]), Rect::ZERO));
    assert!(tree.close_popup("menu"));
    assert!(tree.add_node("root", Node::leaf("dup")));
    assert!(tree.duplicate_ids().is_empty());
}
