//! `NumberInput` 与 `UiTree` 焦点契约的回归测试。
//!
//! `UiTree::set_focus(Some(id))` 在目标已经是焦点时是合法 no-op：不会重发
//! `Focus(true)`。因此组件不能在自己的运行时状态切换里擅自清掉“框架焦点镜像”，
//! 否则重新启用后调用方无法用同 id 请求把状态补回来。

use y901_ui::{Flex, Key, Modifiers, Size, TextMetrics, TextStyle, UiEvent, UiTree, Widget};
use y901_widgets::NumberInput;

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

fn tree() -> UiTree {
    let mut tree = UiTree::new(Box::new(
        Flex::column("root").push(Box::new(NumberInput::new("n", 5.0))),
    ));
    tree.layout(Size::new(240.0, 100.0), &Mono);
    tree
}

#[test]
fn same_id_set_focus_noop_after_reenable_keeps_number_input_editable() {
    let mut tree = tree();
    assert!(tree.set_focus(Some("n".to_string())).is_ok());
    assert_eq!(tree.focus(), Some("n"));
    {
        let input = tree.node_as_mut::<NumberInput>("n").unwrap();
        assert!(Widget::semantics(input).focused);
        assert!(input.set_disabled(true));
        assert!(
            Widget::semantics(input).focused,
            "禁用只应丢弃编辑缓冲，不能清掉框架焦点镜像"
        );
        assert_eq!(input.value(), 5.0);
    }
    assert_eq!(
        tree.focus(),
        Some("n"),
        "UiTree 不会因组件禁用而自动移走焦点；调用方需自行决定焦点迁移"
    );

    {
        let input = tree.node_as_mut::<NumberInput>("n").unwrap();
        assert!(input.set_disabled(false));
        assert!(
            Widget::semantics(input).focused,
            "重新启用后，同 id 焦点仍是框架事实"
        );
    }

    // 关键路径：同 id set_focus 返回成功，但不会派发第二次 Focus(true)。
    assert!(
        tree.set_focus(Some("n".to_string())).is_ok(),
        "同 id set_focus 是合法 no-op"
    );

    tree.dispatch(&UiEvent::Text("7".to_string()));
    tree.dispatch(&UiEvent::Key {
        key: Key::Enter,
        modifiers: Modifiers::default(),
    });

    let input = tree.node_as_mut::<NumberInput>("n").unwrap();
    assert_eq!(
        input.value(),
        57.0,
        "重新启用后不依赖 Focus(true) 重放，输入仍应生效"
    );
}

#[test]
fn moving_focus_away_while_disabled_keeps_mirror_clear_on_reenable() {
    let mut tree = tree();
    assert!(tree.set_focus(Some("n".to_string())).is_ok());
    {
        let input = tree.node_as_mut::<NumberInput>("n").unwrap();
        input.set_disabled(true);
    }

    // 框架仍然可以把焦点移走；组件必须接收并清掉镜像。
    assert!(tree.set_focus(None).is_ok());
    {
        let input = tree.node_as_mut::<NumberInput>("n").unwrap();
        assert!(!Widget::semantics(input).focused);
        assert!(input.set_disabled(false));
        assert!(
            !Widget::semantics(input).focused,
            "焦点被移走后重新启用不得伪造 Focus(true)"
        );
    }
}
