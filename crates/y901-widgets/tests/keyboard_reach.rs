//! **键盘可达性**：鼠标能做的事，键盘也要能做（属性测试 + 定向回归）。
//!
//! 这一组性质来自同一类真实缺口 —— "鼠标点得动、键盘动不了"：
//!
//! 1. **表格排序**：鼠标点表头能排序，键盘此前完全不行（只用键盘的用户面对可排序表束手无策）。
//!    现在 `Enter` 在当前活动列上做三态循环（无 → 升 → 降 → 无），与鼠标共用 `cycle_sort`。
//! 2. **表格当前单元格**：`←/→` 在列间移动、`↑/↓` 换行 —— 两者都必须夹在合法范围内。
//!
//! 为什么用属性测试：键盘状态机是"每步都对、组合起来才错"的典型。

use y901_ui::layout::LayoutCache;
use y901_ui::{
    Constraints, EventCtx, Key, Modifiers, Rect, Size, TextMetrics, TextStyle, UiEvent, Widget,
};
use y901_widgets::{SortOrder, Table, TableColumn};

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

fn table(nrows: usize) -> Table {
    let mut t = Table::new("tb")
        .label("统计")
        .column(TableColumn::fixed("名称", 120.0))
        .column(TableColumn::fixed("数量", 100.0));
    for i in 0..nrows {
        // 刻意让数据顺序与显示顺序不同，排序才看得出来
        t = t.row(vec![format!("行{}", nrows - i), format!("{}", nrows - i)]);
    }
    t
}

fn arrange(t: &mut Table, w: f32, h: f32) {
    let mut cache = LayoutCache::new();
    let c = Constraints::loose(Size::new(w, h));
    let _ = Widget::measure(t, &Mono, c, &mut cache);
    Widget::arrange(t, Rect::new(0.0, 0.0, w, h), &Mono, &mut cache);
}

fn press(t: &mut Table, key: Key, ctx: &mut EventCtx) {
    let _ = Widget::event(
        t,
        ctx,
        &UiEvent::Key {
            key,
            modifiers: Modifiers::default(),
        },
    );
}

/// `Enter` 应在活动列上做三态循环：无 → 升 → 降 → 无（与鼠标点击完全一致）。
#[test]
fn enter_cycles_the_sort_on_the_active_column() {
    let mut t = table(3);
    arrange(&mut t, 400.0, 300.0);
    let mut ctx = EventCtx::new(None, Size::new(400.0, 300.0));

    assert_eq!(t.sort_state(), None, "前置：初始无排序");
    press(&mut t, Key::Enter, &mut ctx);
    assert_eq!(
        t.sort_state(),
        Some((0, SortOrder::Ascending)),
        "第一次 Enter 应为第 0 列升序"
    );
    press(&mut t, Key::Enter, &mut ctx);
    assert_eq!(
        t.sort_state(),
        Some((0, SortOrder::Descending)),
        "第二次 Enter 应为第 0 列降序"
    );
    press(&mut t, Key::Enter, &mut ctx);
    assert_eq!(t.sort_state(), None, "第三次 Enter 应清掉排序");

    // 换列：`→` 之后 Enter 作用在第 1 列
    press(&mut t, Key::Right, &mut ctx);
    press(&mut t, Key::Enter, &mut ctx);
    assert_eq!(
        t.sort_state(),
        Some((1, SortOrder::Ascending)),
        "移动活动列后 Enter 应作用在新列上"
    );
}

/// 不可排序的列上按 `Enter` 必须**什么都不做**（不能偷偷排别人的列）。
#[test]
fn enter_does_nothing_on_a_non_sortable_column() {
    let mut t = Table::new("tb")
        .column(TableColumn::fixed("固定", 120.0).not_sortable())
        .column(TableColumn::fixed("可排", 120.0));
    t = t.row(vec!["a".into(), "1".into()]);
    arrange(&mut t, 400.0, 300.0);
    let mut ctx = EventCtx::new(None, Size::new(400.0, 300.0));
    press(&mut t, Key::Enter, &mut ctx);
    assert_eq!(t.sort_state(), None, "不可排序列不应产生排序");
}

/// `←/→/↑/↓` 的活动列/选中行必须始终在合法范围内（随机连按 200 次）。
#[test]
fn navigation_stays_inside_the_table_for_random_key_sequences() {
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
    let mut rng = Lcg(0x7ab_c0de);
    let rows = 6;
    let mut t = table(rows);
    arrange(&mut t, 400.0, 200.0);
    let mut ctx = EventCtx::new(None, Size::new(400.0, 200.0));
    let keys = [
        Key::Left,
        Key::Right,
        Key::Up,
        Key::Down,
        Key::Home,
        Key::End,
    ];
    for step in 0..200 {
        let k = keys[(rng.next() as usize) % keys.len()];
        press(&mut t, k, &mut ctx);
        arrange(&mut t, 400.0, 200.0);
        if let Some(sel) = t.selected_index() {
            assert!(
                sel < rows,
                "第 {step} 步后选中行 {sel} 越界（共 {rows} 行）"
            );
        }
        let sem = t.semantics();
        let col = sem
            .state
            .get("active_col")
            .and_then(|v| v.as_f64())
            .expect("活动列应可读");
        assert!(
            (0.0..2.0).contains(&col),
            "第 {step} 步后活动列 {col} 越界（共 2 列）"
        );
    }
}
