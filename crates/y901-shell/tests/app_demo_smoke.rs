//! **端到端冒烟测试**：把一个真实应用（顶栏 + 列表 + 树 + 下拉 + 状态行）放在合成事件流里跑。
//!
//! 为什么需要它：到 0.5.1 为止各条验收是散的（像素、无障碍、键盘、性能各测一块），
//! 但**没人验证过"一个真实应用同时满足它们"**。组合态才是 bug 高发区：滚动容器里的列表、
//! 表格在容器里、弹层盖在上面、焦点在多个控件之间跳。
//!
//! 断言的是**不变量**，不是具体像素：
//!
//! 1. 任意随机事件序列下**不 panic**，且布局结果始终有限（没有 NaN / 无穷）；
//! 2. 渲染后脏区**收敛为空**（否则每帧都会重绘 → 空转烧 CPU）；
//! 3. 无障碍树规模**有界**（不会随事件累积膨胀）；
//! 4. 业务副作用可见：点"保存"让状态行数字 +1，搜索词进状态行。
//!
//! UI 与副作用逻辑来自 `y901_shell::app_demo`（示例共用同一份），所以这里测的就是示例。

use y901_shell::app_demo;
use y901_ui::layout::LayoutCache;
use y901_ui::{
    Color, Command, Json, Modifiers, Pos, Rect, RenderCtx, Size, TextMetrics, TextStyle, UiEvent,
    UiTree,
};

struct Mono;
impl TextMetrics for Mono {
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

struct NullCtx;
impl TextMetrics for NullCtx {
    fn measure_text(&self, t: &str, s: &TextStyle) -> Size {
        Mono.measure_text(t, s)
    }
    fn line_height(&self, s: &TextStyle) -> f32 {
        Mono.line_height(s)
    }
    fn scale(&self) -> f32 {
        1.0
    }
}
impl RenderCtx for NullCtx {
    fn size(&self) -> Size {
        Size::new(820.0, 460.0)
    }
    fn fill_rect(&mut self, _r: Rect, _c: Color) {}
    fn stroke_rect(&mut self, _r: Rect, _c: Color, _w: f32) {}
    fn draw_text(&mut self, _o: Pos, _t: &str, _s: &TextStyle) -> f32 {
        0.0
    }
    fn push_clip(&mut self, _r: Rect) {}
    fn pop_clip(&mut self) {}
}

const W: f32 = 820.0;
const H: f32 = 460.0;

fn layout(tree: &mut UiTree) {
    tree.layout(Size::new(W, H), &Mono);
}

fn render(tree: &mut UiTree) {
    tree.invalidate_all();
    tree.render(&mut NullCtx);
}

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
}

/// 所有矩形必须有限（NaN / inf 会让 GPU 后端画飞，也会让命中测试全线失效）。
fn assert_rects_finite(tree: &UiTree) {
    let snap = tree.snapshot();
    fn walk(n: &y901_ui::NodeInfo) {
        let r = n.rect;
        assert!(
            r.x.is_finite() && r.y.is_finite() && r.w.is_finite() && r.h.is_finite(),
            "节点 {} 的矩形不是有限值：{:?}",
            n.id,
            r
        );
        assert!(r.w >= 0.0 && r.h >= 0.0, "节点 {} 尺寸为负：{:?}", n.id, r);
        for c in &n.children {
            walk(c);
        }
    }
    walk(&snap);
}

#[test]
fn app_survives_random_events_and_settles() {
    let mut rng = Lcg(0x5eed_0a11);
    let mut state = app_demo::AppState::default();
    let mut tree = app_demo::build();
    layout(&mut tree);
    render(&mut tree);
    assert!(tree.dirty().is_empty(), "首帧渲染后脏区应清空");

    // 可交互控件的中心点（点击靶子）
    let targets: Vec<Pos> = ["search", "save", "priority"]
        .iter()
        .filter_map(|id| tree.find(id).map(|n| n.rect()))
        .map(|r| Pos::new(r.x + r.w * 0.5, r.y + r.h * 0.5))
        .collect();
    assert!(!targets.is_empty(), "应至少找到搜索框与保存按钮");

    for step in 0..200 {
        match rng.next() % 6 {
            0 => {
                let p = targets[(rng.next() as usize) % targets.len()];
                let _ = tree.dispatch(&UiEvent::MouseMove { pos: p });
                let _ = tree.dispatch(&UiEvent::MouseDown {
                    pos: p,
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                });
                let _ = tree.dispatch(&UiEvent::MouseUp {
                    pos: p,
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                });
            }
            1 => {
                // 键盘：Tab 切焦点 + 方向键
                let keys = [
                    y901_ui::Key::Tab,
                    y901_ui::Key::Down,
                    y901_ui::Key::Right,
                    y901_ui::Key::Enter,
                    y901_ui::Key::Escape,
                ];
                let k = keys[(rng.next() as usize) % keys.len()];
                let _ = tree.dispatch(&UiEvent::Key {
                    key: k,
                    modifiers: Modifiers::default(),
                });
            }
            2 => {
                let _ = tree.dispatch(&UiEvent::Text(
                    char::from(b'a' + (rng.next() % 26) as u8).to_string(),
                ));
            }
            3 => {
                let _ = tree.dispatch(&UiEvent::Wheel {
                    delta: if rng.next().is_multiple_of(2) {
                        2.0
                    } else {
                        -2.0
                    },
                    pos: Pos::new(W * 0.5, H * 0.5),
                    mods: Modifiers::default(),
                });
            }
            4 => {
                let _ = tree.dispatch(&UiEvent::Tick);
            }
            _ => {
                // 模拟 Host::idle：同步搜索词 + 处理待发命令
                app_demo::sync_query(&mut tree, &mut state);
                let cmds = tree.drain_commands();
                for cmd in cmds {
                    let _ = app_demo::handle_command(&mut tree, &mut state, &cmd);
                }
            }
        }
        layout(&mut tree);
        assert_rects_finite(&tree);
        // 无障碍树规模必须有界（组合态下最容易泄漏节点）
        let snap = tree.snapshot();
        let mut n = 0usize;
        fn count(node: &y901_ui::NodeInfo, acc: &mut usize) {
            *acc += 1;
            for c in &node.children {
                count(c, acc);
            }
        }
        count(&snap, &mut n);
        assert!(
            n < 400,
            "第 {step} 步后无障碍树有 {n} 个节点（上限 400）—— 疑似每步都在累积节点"
        );
    }

    // 玩完之后必须能收敛：渲染一次后不再有脏区
    render(&mut tree);
    assert!(
        tree.dirty().is_empty(),
        "200 步随机事件后渲染一次，脏区应变空（否则每帧都重绘）"
    );
}

#[test]
fn save_button_increments_and_shows_in_status() {
    let mut state = app_demo::AppState::default();
    let mut tree = app_demo::build();
    layout(&mut tree);
    render(&mut tree);

    for expected in 1..=3 {
        let cmd = Command::App {
            name: app_demo::CMD_SAVE.to_string(),
            args: Json::obj(),
        };
        assert!(
            app_demo::handle_command(&mut tree, &mut state, &cmd),
            "保存命令应被处理"
        );
        assert_eq!(state.saves, expected);
        let status = tree
            .node_as_mut::<y901_widgets::TextLabel>(app_demo::STATUS_ID)
            .map(|w| w.text().to_string())
            .unwrap_or_default();
        assert!(
            status.contains(&expected.to_string()),
            "状态行应显示保存次数 {expected}，实得 {status:?}"
        );
    }
}

#[test]
fn typing_in_search_updates_the_status_line() {
    let mut state = app_demo::AppState::default();
    let mut tree = app_demo::build();
    layout(&mut tree);
    render(&mut tree);

    let _ = tree.set_focus(Some(app_demo::SEARCH_ID.to_string()));
    for ch in "网".chars() {
        let _ = tree.dispatch(&UiEvent::Text(ch.to_string()));
    }
    app_demo::sync_query(&mut tree, &mut state);
    assert_eq!(state.query, "网", "搜索词应进状态");
    let status = tree
        .node_as_mut::<y901_widgets::TextLabel>(app_demo::STATUS_ID)
        .map(|w| w.text().to_string())
        .unwrap_or_default();
    assert!(
        status.contains("过滤") && status.contains('网'),
        "状态行应显示过滤词，实得 {status:?}"
    );
    let _ = &mut LayoutCache::new();
}
