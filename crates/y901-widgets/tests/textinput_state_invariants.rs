//! **`TextInput` 多状态叠加的不变量：密码 × 占位 × IME 组合态**。
//!
//! 这三个状态单独看都简单，叠在一起才是事故现场：
//!
//! - **密码**：原文一个字都不能出现在**语义**（外部工具只读语义）或**绘制文本**里 ——
//!   只挡一处等于没挡；
//! - **占位提示**：不得进语义 label/value/description（敏感应用的提示会被读走），
//!   这条是 `password_placeholder.rs` 明确要求的；
//! - **IME 预编辑**：组字串只画不提交，组字中的 Backspace/Delete **不能碰正文**
//!   （删字归输入法管）。
//!
//! 本文件把三者交叉验证：掩码长度按**字符数**而非字节数（"中" 显示 1 个 `*`，
//! 不是 3 个 —— 按字节数打码会直接泄漏"这个字段里有几个字节的中文"）。

use std::cell::Cell;
use std::rc::Rc;

use y901_ui::{
    json::Json, Color, Constraints, EventCtx, EventResult, Flex, MouseButton, Pos, Rect, RenderCtx,
    Semantics, Size, TextMetrics, TextStyle, UiEvent, UiTree, Widget,
};
use y901_widgets::TextInput;

struct Rec {
    texts: Vec<String>,
    fills: Vec<(Rect, Color)>,
}
impl TextMetrics for Rec {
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
impl RenderCtx for Rec {
    fn size(&self) -> Size {
        Size::new(320.0, 100.0)
    }
    fn fill_rect(&mut self, r: Rect, c: Color) {
        self.fills.push((r, c));
    }
    fn stroke_rect(&mut self, _r: Rect, _c: Color, _w: f32) {}
    fn draw_text(&mut self, _o: Pos, t: &str, _s: &TextStyle) -> f32 {
        self.texts.push(t.to_string());
        t.chars().count() as f32 * 8.0
    }
    fn push_clip(&mut self, _r: Rect) {}
    fn pop_clip(&mut self) {}
}

/// 只记录是否收到 `MouseMove` 的命中小部件。
///
/// 用来验证 `UiTree` 的全局指针捕获是否真的释放：捕获还在时，即使鼠标几何上
/// 位于它上面，移动事件也会被强制送给捕获者。
struct MouseProbe {
    id: &'static str,
    moves: Rc<Cell<u32>>,
    rect: Rect,
}

impl Widget for MouseProbe {
    fn id(&self) -> &str {
        self.id
    }

    fn measure(
        &mut self,
        _metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        constraints.constrain(Size::new(constraints.max.w, 40.0))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        _metrics: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, _ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if matches!(event, UiEvent::MouseMove { .. }) {
            self.moves.set(self.moves.get() + 1);
        }
        EventResult::Ignored
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

    fn semantics(&self) -> Semantics {
        Semantics::default().exposed(true)
    }
}

fn tree_with(input: TextInput) -> UiTree {
    let mut tree = UiTree::new(Box::new(
        y901_ui::layout::Flex::column("root").push(Box::new(input)),
    ));
    tree.layout(Size::new(320.0, 100.0), &Metrics);
    let _ = tree.set_focus(Some("ti".to_string()));
    tree.dispatch(&UiEvent::Focus(true));
    tree.layout(Size::new(320.0, 100.0), &Metrics);
    tree
}

fn tree_with_mouse_probe() -> (UiTree, Rc<Cell<u32>>) {
    let moves = Rc::new(Cell::new(0));
    let probe = MouseProbe {
        id: "probe",
        moves: moves.clone(),
        rect: Rect::ZERO,
    };
    let mut tree = UiTree::new(Box::new(
        Flex::column("root")
            .push(Box::new(TextInput::new("ti").with_text("abc")))
            .push(Box::new(probe)),
    ));
    tree.layout(Size::new(320.0, 100.0), &Metrics);
    (tree, moves)
}

struct Metrics;
impl TextMetrics for Metrics {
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

fn draw(tree: &mut UiTree) -> Rec {
    let mut rec = Rec {
        texts: Vec::new(),
        fills: Vec::new(),
    };
    tree.invalidate_all();
    tree.render(&mut rec);
    rec
}

fn widget_text(tree: &mut UiTree) -> String {
    tree.node_as_mut::<TextInput>("ti")
        .map(|w| w.text().to_string())
        .unwrap_or_default()
}

fn widget_sem(tree: &mut UiTree) -> Semantics {
    tree.node_as_mut::<TextInput>("ti")
        .map(|w| Widget::semantics(w))
        .unwrap_or_default()
}

/// **密码模式：原文一个字都不能出现在语义或绘制文本里**。
#[test]
fn password_mode_never_leaks_the_plaintext() {
    let secrets = ["hunter2", "中文密码", "p@ss w0rd!", "s3cr3t!"];
    for secret in secrets {
        let tree = tree_with(TextInput::new("ti").with_text(secret).password(true));
        let sem = {
            let mut t = tree;
            widget_sem(&mut t)
        };
        assert_eq!(
            sem.value.chars().count(),
            secret.chars().count(),
            "掩码长度必须等于字符数（中文 1 个 *，不是 3 个）：secret={secret:?} value={:?}",
            sem.value
        );
        assert!(
            sem.value.chars().all(|c| c == '*'),
            "语义 value 里出现了非掩码字符：secret={secret:?} value={:?}",
            sem.value
        );
        assert!(
            !sem.label.contains(secret) && !sem.description.contains(secret),
            "语义 label/description 泄漏了原文：secret={secret:?} label={:?}",
            sem.label
        );
    }
}

/// **密码模式的绘制文本也必须是纯掩码**（不能只挡语义挡不住像素）。
#[test]
fn password_mode_draws_only_masks() {
    for secret in ["hello", "中文", "x y"] {
        let mut tree = tree_with(TextInput::new("ti").with_text(secret).password(true));
        let rec = draw(&mut tree);
        let joined: String = rec.texts.join("");
        assert!(
            !joined.is_empty(),
            "密码框应画出掩码占位（secret={secret:?}）"
        );
        for ch in joined.chars() {
            assert_eq!(
                ch, '*',
                "绘制文本里出现非掩码字符 {ch:?}：secret={secret:?} 画出={joined:?}"
            );
        }
        assert_eq!(
            joined.chars().count(),
            secret.chars().count(),
            "掩码个数应等于字符数：secret={secret:?} 画出={joined:?}"
        );
    }
}

/// **占位提示不得进入语义**（敏感应用的提示会被外部工具读走）。
#[test]
fn placeholder_never_becomes_the_semantic_label() {
    let mut tree = tree_with(
        TextInput::new("ti")
            .placeholder("请输入口令")
            .password(true),
    );
    let sem = widget_sem(&mut tree);
    assert!(
        !sem.label.contains("请输入口令"),
        "占位提示泄漏进了 label：{:?}",
        sem.label
    );
    assert!(
        !sem.value.contains("请输入口令"),
        "占位提示泄漏进了 value：{:?}",
        sem.value
    );
    assert!(
        !sem.description.contains("请输入口令"),
        "占位提示泄漏进了 description：{:?}",
        sem.description
    );
}

/// **IME 预编辑串不得进入正文**，且组合态下删键不碰缓冲区。
#[test]
fn preedit_never_enters_the_buffer_and_blocks_deletion() {
    let mut tree = tree_with(TextInput::new("ti").with_text("abc"));
    // 组字中：预编辑串只画不提交
    tree.dispatch(&UiEvent::Compose("zhong".to_string()));
    assert_eq!(widget_text(&mut tree), "abc", "组字中不应改正文");
    // 组字中按 Backspace：必须被吃掉，不动正文
    tree.dispatch(&UiEvent::Key {
        key: y901_ui::Key::Backspace,
        modifiers: y901_ui::Modifiers::default(),
    });
    assert_eq!(
        widget_text(&mut tree),
        "abc",
        "组字中按 Backspace 不能删正文（删字归输入法管）"
    );
    // 提交：预编辑串进入正文
    tree.dispatch(&UiEvent::Text("中".to_string()));
    assert!(
        widget_text(&mut tree).starts_with("abc"),
        "提交后正文应保留原内容：{:?}",
        widget_text(&mut tree)
    );
    assert!(
        widget_text(&mut tree).contains('中'),
        "提交的字符应进入正文：{:?}",
        widget_text(&mut tree)
    );
}

/// RPC `set_text` 是整体替换，不是插入：旧组字串/选区必须一起消失。
#[test]
fn rpc_set_text_clears_composition_and_selection() {
    let mut tree = tree_with(TextInput::new("ti").with_text("旧文本"));
    tree.dispatch(&UiEvent::Compose("nihao".to_string()));
    tree.dispatch(&UiEvent::Action {
        name: "select_all".into(),
        args: Json::obj(),
    });
    {
        let input = tree.node_as_mut::<TextInput>("ti").unwrap();
        assert_eq!(input.preedit(), "nihao");
        assert!(input.selection().is_some());
    }

    let result = tree.dispatch(&UiEvent::Action {
        name: "set_text".into(),
        args: Json::obj().set("text", "外部"),
    });
    assert_eq!(result, y901_ui::EventResult::Redraw);

    {
        let input = tree.node_as_mut::<TextInput>("ti").unwrap();
        assert_eq!(input.text(), "外部");
        assert!(input.preedit().is_empty(), "RPC 整体替换后旧拼音不能残留");
        assert_eq!(input.selection(), None, "RPC 整体替换后旧选区必须清空");
        assert_eq!(input.cursor(), "外部".len());
    }

    tree.dispatch(&UiEvent::Text("X".to_string()));
    assert_eq!(
        widget_text(&mut tree),
        "外部X",
        "替换后的下一次输入不能拼到旧文本上"
    );
}

/// 失焦是 IME 组合态的硬边界：控件必须丢掉只对旧焦点有效的 preedit。
#[test]
fn focus_loss_clears_ime_composition_in_real_tree() {
    let mut tree = tree_with(TextInput::new("ti").with_text("abc"));
    tree.dispatch(&UiEvent::Compose("nihao".to_string()));
    {
        let input = tree.node_as_mut::<TextInput>("ti").unwrap();
        assert_eq!(input.preedit(), "nihao");
        assert!(input.is_focused());
    }

    assert!(tree.set_focus(None).is_ok(), "失焦请求应被框架接受");
    assert_eq!(tree.focus(), None);
    let input = tree.node_as_mut::<TextInput>("ti").unwrap();
    assert!(!input.is_focused());
    assert!(
        input.preedit().is_empty(),
        "Focus(false) 后旧组合串不能继续残留/绘制"
    );
}

/// RPC `insert_text` 是提交动作：写入正文后必须消费旧 preedit。
#[test]
fn rpc_insert_text_clears_ime_composition_in_real_tree() {
    let mut tree = tree_with(TextInput::new("ti").with_text("abc"));
    tree.dispatch(&UiEvent::Compose("zhong".to_string()));

    let result = tree.dispatch(&UiEvent::Action {
        name: "insert_text".into(),
        args: Json::obj().set("text", "中"),
    });
    assert_eq!(result, EventResult::Redraw);

    let input = tree.node_as_mut::<TextInput>("ti").unwrap();
    assert_eq!(input.text(), "abc中");
    assert!(
        input.preedit().is_empty(),
        "RPC insert_text 后旧拼音不能继续挂在游标处"
    );
    assert!(input.is_focused(), "文本提交不应偷走焦点");
}

/// `MouseDown -> RPC set_text -> 没有 MouseUp` 也不能留下全局捕获。
///
/// 验证方式不依赖私有字段：先在探针几何位置发 MouseMove，捕获还在时它收不到；
/// RPC 替换文本后再发同样事件，捕获已释放就必须命中探针。
#[test]
fn rpc_set_text_releases_own_pointer_capture_without_mouse_up() {
    let (mut tree, probe_moves) = tree_with_mouse_probe();
    let _ = tree.set_focus(Some("ti".to_string()));

    let snapshot = tree.snapshot();
    let input_rect = snapshot.find("ti").expect("输入框应存在").rect;
    let probe_rect = snapshot.find("probe").expect("探针应存在").rect;
    let input_pos = Pos::new(input_rect.x + 4.0, input_rect.y + input_rect.h / 2.0);
    let probe_pos = Pos::new(probe_rect.x + 4.0, probe_rect.y + probe_rect.h / 2.0);

    tree.dispatch(&UiEvent::MouseDown {
        pos: input_pos,
        button: MouseButton::Left,
        modifiers: Default::default(),
    });
    tree.dispatch(&UiEvent::Compose("nihao".to_string()));

    tree.dispatch(&UiEvent::MouseMove { pos: probe_pos });
    assert_eq!(
        probe_moves.get(),
        0,
        "前置条件：MouseDown 后输入框应持有捕获，几何命中探针也应先送给捕获者"
    );

    let result = tree.dispatch(&UiEvent::Action {
        name: "set_text".into(),
        args: Json::obj().set("text", "外部"),
    });
    assert_eq!(result, EventResult::Redraw);
    {
        let input = tree.node_as_mut::<TextInput>("ti").unwrap();
        assert_eq!(input.text(), "外部");
        assert!(input.preedit().is_empty(), "RPC set_text 必须清理组合态");
    }

    // 不发送 MouseUp。如果 RPC set_text 没释放自己的捕获，这里仍会路由给输入框。
    tree.dispatch(&UiEvent::MouseMove { pos: probe_pos });
    assert_eq!(
        probe_moves.get(),
        1,
        "RPC set_text 后不得残留输入框的全局指针捕获"
    );
}
