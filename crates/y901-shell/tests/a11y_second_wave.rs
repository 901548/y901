//! **第二波控件**的语义期望表（`Tabs` / `Menu` / `ContextMenu` / `Tooltip` / `RichText` /
//! `Dialog` / `Skeleton`）。
//!
//! 这张表来自第二轮矩阵扫尾（2026-11-29）。第一轮矩阵覆盖的是表单与虚拟列表；
//! 这一轮把**剩下的控件**逐一过一遍，一次发现五个语义缺陷：
//!
//! | 控件 | 缺陷 | 读屏器听到的 |
//! |---|---|---|
//! | `Tabs` | 没有 `role()`（默认 `panel`）+ **一个页签都不导出** | "面板"，且列不出有几个页签 |
//! | `Tabs` | 容器名借用第一个标签标题 | "一"（听起来像一个标签） |
//! | `Tooltip` | `role()` 默认 `panel` | "面板"而不是"工具提示" |
//! | `RichText` | `role()` 默认 `panel`，正文塞进 `label`、`value` 为空 | 把整段文章念成控件名，内容读不到 |
//! | `Menu` | `label` 硬编码英文 `"menu"` | 念 "menu" |
//! | `Skeleton` | `exposed(true)`（注释却写着"不该念"） | 一个没有名字的"面板" |
//!
//! 断言的是**语义**（读屏器唯一能看到的东西），不比对内部字段。

use y901_ui::layout::LayoutCache;
use y901_ui::{Constraints, Rect, Size, TextMetrics, TextStyle, Widget};
use y901_widgets::{ContextMenu, Dialog, Menu, RichText, Skeleton, Tabs, Tooltip};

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

fn arrange(w: &mut dyn Widget) {
    let mut cache = LayoutCache::new();
    let c = Constraints::loose(Size::new(400.0, 300.0));
    let _ = w.measure(&Mono, c, &mut cache);
    w.arrange(Rect::new(0.0, 0.0, 300.0, 200.0), &Mono, &mut cache);
}

/// 标签栏：角色正确、**每个页签都导出**、活动后代指向当前页签。
#[test]
fn tabs_expose_a_tab_list_with_one_node_per_tab() {
    let mut tabs = Tabs::new(
        "t",
        vec!["一".into(), "二".into()],
        Box::new(|_, _, _, _| {}),
    );
    arrange(&mut tabs);

    assert_eq!(tabs.role().as_str(), "tab_list", "标签栏的角色");
    let sem = tabs.semantics();
    assert!(
        sem.label.is_empty(),
        "容器名不该借用某个标签的标题（实得 {:?}）",
        sem.label
    );

    let kids = tabs.a11y_virtual_children();
    assert_eq!(
        kids.len(),
        2,
        "两个页签应各导出一个节点，实得 {}",
        kids.len()
    );
    assert!(
        kids.iter().all(|k| k.role.as_str() == "tab"),
        "子节点角色应为 tab"
    );
    // 选中态走语义的 `selected` 字段（不是 `state` 里的键）
    let selected: Vec<_> = kids
        .iter()
        .filter(|k| k.semantics.selected == Some(true))
        .collect();
    assert_eq!(selected.len(), 1, "恰有一个页签是选中的");

    // 活动后代必须指向真实存在的那个页签
    let ad = sem.active_descendant.expect("标签栏应报活动后代");
    assert!(
        kids.iter().any(|k| k.id == ad),
        "活动后代 {ad} 不在导出的页签里"
    );
}

/// 工具提示 / 富文本 / 骨架屏 / 菜单：角色与可见性。
#[test]
fn second_wave_roles_and_visibility_are_semantic() {
    let mut tip = Tooltip::new("tip", "提示文字");
    arrange(&mut tip);
    assert_eq!(tip.role().as_str(), "tooltip", "工具提示的角色");
    assert_eq!(tip.semantics().label, "提示文字", "提示文字就是它的名字");

    let mut rt = RichText::new("rt");
    arrange(&mut rt);
    assert_eq!(rt.role().as_str(), "text", "富文本的角色应为文本");

    let mut menu = Menu::new("m");
    arrange(&mut menu);
    let sem = menu.semantics();
    assert!(
        sem.label.is_empty(),
        "菜单不该硬编码英文名（实得 {:?}）—— 用 `.label(..)` 指定",
        sem.label
    );
    assert!(
        sem.actions.iter().any(|a| a.name == "select"),
        "菜单应暴露 select 动作"
    );

    // 右键菜单与菜单一致
    let mut cm = ContextMenu::new("cm", vec!["复制".into()]).on_select(|_, _| {});
    arrange(&mut cm);
    assert!(
        cm.semantics().actions.iter().any(|a| a.name == "select"),
        "右键菜单也应暴露 select 动作（与 Menu 一致）"
    );

    // 骨架屏是装饰：**不该出现在无障碍树里**（注释早就这么写，实现却 exposed=true）
    let mut sk = Skeleton::new("sk");
    arrange(&mut sk);
    assert!(
        !sk.semantics().exposed_to_ai,
        "骨架屏是装饰件，不该被读屏器念"
    );

    // 对话框：角色 + 关闭动作
    let mut dlg = Dialog::new("dlg", "标题");
    arrange(&mut dlg);
    assert_eq!(dlg.role().as_str(), "dialog", "对话框的角色");
    assert_eq!(dlg.semantics().label, "标题", "对话框标题即名字");
    assert!(
        dlg.semantics().actions.iter().any(|a| a.name == "close"),
        "对话框应暴露 close 动作"
    );
}
