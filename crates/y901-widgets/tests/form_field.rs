//! FormField 包装控件的行为契约。

use y901_a11y::accesskit::{Invalid as AkInvalid, Role as AkRole};
use y901_a11y::aria::SENSITIVE_VALUE_PLACEHOLDER;
use y901_a11y::{to_aria_tree, to_tree_update_with_map};
use y901_ui::layout::LayoutCache;
use y901_ui::{
    Color, Constraints, EventCtx, EventResult, Flex, Json, MouseButton, Pos, Rect, RenderCtx, Role,
    Size, TextMetrics, TextStyle, UiEvent, UiTree, Widget,
};
use y901_widgets::{FormField, TextArea, TextInput};

const SENSITIVE_FORM_ERROR_901: &str = "SENSITIVE_FORM_ERROR_901";
const SNAPSHOT_REDACTED_PLACEHOLDER: &str = "<redacted>";

struct Mono;

impl TextMetrics for Mono {
    fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
        let mut width = 0.0;
        for ch in text.chars() {
            width += if (ch as u32) >= 0x2E80 { 16.0 } else { 8.0 };
        }
        Size::new(width, 16.0)
    }

    fn line_height(&self, _style: &TextStyle) -> f32 {
        16.0
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

/// 记录文本绘制位置，用于验证“标签在输入框上方、帮助/错误在下方”。
#[derive(Default)]
struct Recorder {
    texts: Vec<(f32, f32, String, Color)>,
}

impl TextMetrics for Recorder {
    fn measure_text(&self, text: &str, style: &TextStyle) -> Size {
        Mono.measure_text(text, style)
    }

    fn line_height(&self, style: &TextStyle) -> f32 {
        Mono.line_height(style)
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

impl RenderCtx for Recorder {
    fn size(&self) -> Size {
        Size::new(400.0, 300.0)
    }

    fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

    fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

    fn draw_text(&mut self, origin: Pos, text: &str, style: &TextStyle) -> f32 {
        self.texts
            .push((origin.x, origin.y, text.to_string(), style.fg));
        self.measure_text(text, style).w
    }

    fn push_clip(&mut self, _rect: Rect) {}

    fn pop_clip(&mut self) {}
}

/// 一个永远关闭的包装节点，用来验证语义目标不会穿透关闭子树。
struct ClosedSubtree {
    id: String,
    child: Box<dyn Widget>,
    rect: Rect,
}

impl ClosedSubtree {
    fn new(id: &str, child: impl Widget + 'static) -> Self {
        Self {
            id: id.to_string(),
            child: Box::new(child),
            rect: Rect::ZERO,
        }
    }
}

impl Widget for ClosedSubtree {
    fn id(&self) -> &str {
        &self.id
    }

    fn is_open(&self) -> bool {
        false
    }

    fn children(&self) -> &[Box<dyn Widget>] {
        std::slice::from_ref(&self.child)
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        cache: &mut LayoutCache,
    ) -> Size {
        self.child.measure(metrics, constraints, cache)
    }

    fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
        self.rect = rect;
        self.child.arrange(rect, metrics, cache);
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
}

fn measure_arrange(field: &mut FormField, width: f32, cache: &mut LayoutCache) -> (Size, Rect) {
    let size = field.measure(&Mono, Constraints::loose(Size::new(width, 600.0)), cache);
    let rect = Rect::new(0.0, 0.0, width, size.h);
    field.arrange(rect, &Mono, cache);
    (size, rect)
}

#[test]
fn semantics_report_field_label_required_invalid_and_messages() {
    let field = FormField::new("form.email")
        .label("邮箱")
        .required(true)
        .help_text("用于接收登录通知")
        .error("格式不正确")
        .child(TextInput::new("form.email.input"));
    assert_eq!(field.role(), Role::FORM_FIELD);

    let sem = field.semantics();
    assert!(sem.exposed_to_ai, "字段必须进入无障碍/外部工具语义树");
    assert_eq!(sem.label, "邮箱");
    assert_eq!(sem.required, Some(true));
    assert_eq!(sem.invalid, Some(true));
    assert!(
        sem.description.contains("用于接收登录通知"),
        "帮助文字必须进入描述：{:?}",
        sem.description
    );
    assert!(
        sem.description.contains("格式不正确"),
        "错误文字必须进入描述：{:?}",
        sem.description
    );
    assert!(sem
        .props
        .iter()
        .any(|(key, value)| key == "required" && value == "true"));
    assert!(sem
        .props
        .iter()
        .any(|(key, value)| key == "invalid" && value == "true"));
}

#[test]
fn invalid_false_hides_error_but_keeps_text_for_later() {
    let mut field = FormField::new("form.name")
        .label("姓名")
        .help_text("请填写真实姓名")
        .error("不能为空")
        .invalid(false)
        .child(TextInput::new("form.name.input"));

    let sem = field.semantics();
    assert_eq!(sem.invalid, Some(false));
    assert!(
        !sem.description.contains("不能为空"),
        "无效态关闭时错误文案不应出现在描述里：{:?}",
        sem.description
    );

    field.set_invalid(true);
    let sem = field.semantics();
    assert_eq!(sem.invalid, Some(true));
    assert!(
        sem.description.contains("不能为空"),
        "重新设为无效后错误文案应恢复：{:?}",
        sem.description
    );

    field.clear_error();
    let sem = field.semantics();
    assert_eq!(sem.invalid, Some(false));
    assert!(
        !sem.description.contains("不能为空"),
        "clear_error 应同时清除错误文案"
    );

    field.set_error("");
    let sem = field.semantics();
    assert_eq!(
        sem.invalid,
        Some(false),
        "空错误文案应按清除处理，而不是进入无提示的无效态"
    );
}

#[test]
fn height_grows_with_label_help_and_visible_error() {
    let mut cache = LayoutCache::new();
    let mut plain = FormField::new("plain").child(TextInput::new("plain.input"));
    let plain_h = plain
        .measure(
            &Mono,
            Constraints::loose(Size::new(320.0, 400.0)),
            &mut cache,
        )
        .h;

    let mut full = FormField::new("full")
        .label("邮箱")
        .required(true)
        .help_text("用于接收登录通知")
        .child(TextInput::new("full.input"));
    let full_h = full
        .measure(
            &Mono,
            Constraints::loose(Size::new(320.0, 400.0)),
            &mut cache,
        )
        .h;
    assert!(full_h > plain_h, "标签与帮助文字必须增加高度");

    full.set_error("格式不正确");
    let with_error_h = full
        .measure(
            &Mono,
            Constraints::loose(Size::new(320.0, 400.0)),
            &mut cache,
        )
        .h;
    assert!(
        with_error_h > full_h,
        "错误文字必须增加高度：{full_h} -> {with_error_h}"
    );

    full.set_invalid(false);
    let hidden_h = full
        .measure(
            &Mono,
            Constraints::loose(Size::new(320.0, 400.0)),
            &mut cache,
        )
        .h;
    assert_eq!(
        hidden_h, full_h,
        "隐藏错误时应回到无错误时的高度，而不是继续占位"
    );
}

#[test]
fn long_help_text_wraps_and_increases_height() {
    let mut cache = LayoutCache::new();
    let mut field = FormField::new("wrap")
        .label("说明")
        .help_text("这是一段很长的帮助文字，用来验证窄宽度下会折行并且布局高度随之增长。")
        .child(TextInput::new("wrap.input"));

    let wide_h = field
        .measure(
            &Mono,
            Constraints::loose(Size::new(640.0, 500.0)),
            &mut cache,
        )
        .h;
    let narrow_h = field
        .measure(
            &Mono,
            Constraints::loose(Size::new(120.0, 500.0)),
            &mut cache,
        )
        .h;
    assert!(
        narrow_h > wide_h,
        "窄宽度下帮助文字应折行并增加高度：wide={wide_h}, narrow={narrow_h}"
    );
}

#[test]
fn child_sits_between_label_and_footer_text() {
    let mut cache = LayoutCache::new();
    let mut field = FormField::new("order")
        .label("备注")
        .help_text("最多 200 字")
        .error("超过长度限制")
        .child(TextInput::new("order.input"));
    let (size, _) = measure_arrange(&mut field, 360.0, &mut cache);
    let child = field.children()[0].rect();
    assert!(child.y > 0.0, "输入控件应在标签下方");
    assert!(
        child.bottom() < size.h,
        "输入控件下方必须还留有帮助/错误文字空间"
    );

    let mut rec = Recorder::default();
    field.render(&mut rec);
    let label_y = rec
        .texts
        .iter()
        .find(|(_, _, text, _)| text == "备注")
        .map(|(_, y, _, _)| *y)
        .expect("应绘制标签");
    let help_y = rec
        .texts
        .iter()
        .find(|(_, _, text, _)| text == "最多 200 字")
        .map(|(_, y, _, _)| *y)
        .expect("应绘制帮助文字");
    let error_y = rec
        .texts
        .iter()
        .find(|(_, _, text, _)| text == "超过长度限制")
        .map(|(_, y, _, _)| *y)
        .expect("应绘制错误文字");
    assert!(label_y < child.y, "标签应在输入控件上方");
    assert!(help_y >= child.bottom(), "帮助文字应在输入控件下方");
    assert!(error_y > help_y, "错误文字应在帮助文字下方");
}

#[test]
fn clicking_label_focuses_first_focusable_descendant() {
    let mut cache = LayoutCache::new();
    let mut field = FormField::new("login")
        .label("用户名")
        .child(TextInput::new("login.input"));
    measure_arrange(&mut field, 320.0, &mut cache);

    let mut ctx = EventCtx::new(None, Size::new(320.0, 200.0));
    let result = field.event(
        &mut ctx,
        &UiEvent::MouseUp {
            pos: Pos::new(2.0, 2.0),
            button: MouseButton::Left,
            modifiers: y901_ui::Modifiers::default(),
        },
    );
    assert_eq!(result, EventResult::Handled);
    assert_eq!(
        ctx.focus_request.as_deref(),
        Some("login.input"),
        "点击标签应把焦点交给可聚焦子控件"
    );
}

#[test]
fn validation_state_and_focus_target_are_readable_for_controllers() {
    let mut field = FormField::new("state")
        .label("状态")
        .required(true)
        .help_text("帮助")
        .error("错误")
        .child(TextInput::new("state.input"));
    assert!(field.is_required());
    assert!(field.is_invalid());
    assert_eq!(field.error_text(), Some("错误"));
    assert_eq!(field.focus_target(), Some("state.input"));

    field.set_invalid(false);
    assert!(!field.is_invalid());
    assert_eq!(
        field.error_text(),
        Some("错误"),
        "隐藏错误不应丢失后续可恢复的文案"
    );

    field.clear_error();
    assert_eq!(field.error_text(), None);
    field.set_error(" \t\n ");
    assert!(!field.is_invalid(), "仅空白错误文案不得打开无效态");
    assert_eq!(field.error_text(), None);
    assert_eq!(field.focus_target(), Some("state.input"));

    let disabled = FormField::new("disabled")
        .label("禁用")
        .child(TextInput::new("disabled.input").disabled(true));
    assert_eq!(
        disabled.focus_target(),
        None,
        "禁用输入框不能作为字段焦点目标"
    );
}

#[test]
fn semantics_target_skips_closed_subtrees() {
    let field = FormField::new("form.conditional").label("条件字段").child(
        Flex::column("conditional.branch")
            .push(Box::new(ClosedSubtree::new(
                "conditional.closed",
                TextInput::new("conditional.closed.input"),
            )))
            .push(Box::new(TextInput::new("conditional.open.input"))),
    );
    assert_eq!(
        field.focus_target(),
        Some("conditional.open.input"),
        "焦点目标也必须跳过关闭子树"
    );

    let mut tree = UiTree::new(Box::new(field));
    tree.layout(Size::new(360.0, 200.0), &Mono);
    let snapshot = tree.snapshot();

    let open = snapshot
        .find("conditional.open.input")
        .expect("打开输入框必须在语义树里");
    assert_eq!(
        open.semantics.label, "条件字段",
        "字段语义应落在打开且可聚焦的输入框上"
    );
    let closed = snapshot
        .find("conditional.closed.input")
        .expect("关闭子树里的输入框仍在节点树里");
    assert!(
        closed.semantics.label.is_empty(),
        "字段语义不得落到关闭子树的后代上"
    );
}

#[test]
fn semantics_target_keeps_disabled_control_but_focus_target_skips_it() {
    let field = FormField::new("form.disabled").label("禁用字段").child(
        Flex::column("disabled.branch")
            .push(Box::new(TextInput::new("disabled.input").disabled(true)))
            .push(Box::new(TextInput::new("after.disabled.input"))),
    );
    assert_eq!(
        field.focus_target(),
        Some("after.disabled.input"),
        "焦点目标必须跳过禁用控件"
    );

    let mut tree = UiTree::new(Box::new(field));
    tree.layout(Size::new(360.0, 200.0), &Mono);
    let snapshot = tree.snapshot();

    let disabled = snapshot
        .find("disabled.input")
        .expect("禁用输入框必须在语义树里");
    assert_eq!(
        disabled.semantics.label, "禁用字段",
        "禁用控件仍应保留字段名和校验语义"
    );
    let after = snapshot
        .find("after.disabled.input")
        .expect("后续输入框必须在语义树里");
    assert!(
        after.semantics.label.is_empty(),
        "禁用控件仍是语义目标时，后续控件不应截获字段名"
    );
}

#[test]
fn child_semantics_receive_field_metadata_in_a11y_tree() {
    let field = FormField::new("form.email")
        .label("邮箱")
        .required(true)
        .help_text("用于接收登录通知")
        .error("格式不正确")
        .child(TextInput::new("form.email.input"));
    let mut tree = UiTree::new(Box::new(field));
    tree.layout(Size::new(360.0, 200.0), &Mono);

    let snapshot = tree.snapshot();
    let child = snapshot
        .find("form.email.input")
        .expect("输入控件必须在语义树里");
    assert_eq!(
        child.semantics.label, "邮箱",
        "容器应把字段名补到直接子输入控件上"
    );
    assert_eq!(child.semantics.required, Some(true));
    assert_eq!(child.semantics.invalid, Some(true));
    assert!(
        child.semantics.description.contains("用于接收登录通知"),
        "帮助文字应进入子控件描述：{:?}",
        child.semantics.description
    );

    let group = snapshot
        .find("form.email")
        .expect("字段包装节点必须在语义树里");
    assert_eq!(group.role, Role::FORM_FIELD);
    assert_eq!(group.semantics.required, Some(true));
    assert_eq!(group.semantics.invalid, Some(true));

    let (update, _map) = to_tree_update_with_map(tree.snapshot());
    let ak_group = update
        .nodes
        .iter()
        .find(|(_, node)| node.role() == AkRole::Group)
        .map(|(_, node)| node)
        .expect("FormField 应映射为 AccessKit Group");
    assert_eq!(ak_group.label(), Some("邮箱"));
    assert!(ak_group.is_required());
    assert_eq!(ak_group.invalid(), Some(AkInvalid::True));

    let ak_input = update
        .nodes
        .iter()
        .find(|(_, node)| node.role() == AkRole::TextInput)
        .map(|(_, node)| node)
        .expect("输入控件应映射为 AccessKit TextInput");
    assert_eq!(ak_input.label(), Some("邮箱"));
    assert!(ak_input.is_required());
    assert_eq!(ak_input.invalid(), Some(AkInvalid::True));
    assert!(
        ak_input
            .description()
            .is_some_and(|text| text.contains("用于接收登录通知")),
        "输入控件描述应包含帮助文字：{:?}",
        ak_input.description()
    );

    let aria = to_aria_tree(&snapshot).expect("ARIA 镜像");
    assert_eq!(aria.role, "group");
    assert_eq!(aria.attr("aria-label"), Some("邮箱"));
    assert_eq!(aria.attr("aria-required"), Some("true"));
    assert_eq!(aria.attr("aria-invalid"), Some("true"));
    let aria_input = aria
        .children
        .iter()
        .find(|node| node.role == "textbox")
        .expect("ARIA 树里应有输入框");
    assert_eq!(aria_input.attr("aria-label"), Some("邮箱"));
    assert_eq!(aria_input.attr("aria-required"), Some("true"));
    assert_eq!(aria_input.attr("aria-invalid"), Some("true"));

    // 嵌套容器：字段元数据必须穿过两层 Flex，挂到真正的输入框上。
    let mut nested_tree = UiTree::new(Box::new(
        FormField::new("form.nested")
            .label("密码")
            .required(true)
            .error("不能为空")
            .child(
                Flex::column("form.nested.outer").push(Box::new(
                    Flex::column("form.nested.inner")
                        .push(Box::new(TextInput::new("form.nested.input"))),
                )),
            ),
    ));
    nested_tree.layout(Size::new(360.0, 200.0), &Mono);
    let nested_snapshot = nested_tree.snapshot();
    let nested_input = nested_snapshot
        .find("form.nested.input")
        .expect("嵌套输入框必须在语义树里");
    assert_eq!(nested_input.semantics.label, "密码");
    assert_eq!(nested_input.semantics.required, Some(true));
    assert_eq!(nested_input.semantics.invalid, Some(true));
    assert!(nested_input.semantics.description.contains("不能为空"));
    for wrapper in ["form.nested.outer", "form.nested.inner"] {
        let node = nested_snapshot.find(wrapper).expect("容器必须在语义树里");
        assert!(
            node.semantics.label.is_empty(),
            "{wrapper} 不应截获字段元数据"
        );
        assert_eq!(node.semantics.required, None);
        assert_eq!(node.semantics.invalid, None);
    }
}

#[test]
fn password_text_input_receives_form_field_label_and_masks_value() {
    let secret = "correct horse battery staple";
    let field = FormField::new("form.password").label("密码").child(
        TextInput::new("form.password.input")
            .password(true)
            .with_text(secret),
    );
    let mut tree = UiTree::new(Box::new(field));
    tree.layout(Size::new(360.0, 200.0), &Mono);

    let snapshot = tree.snapshot();
    let input = snapshot
        .find("form.password.input")
        .expect("密码输入框必须在语义树里");
    assert_eq!(input.semantics.label, "密码");
    assert!(input.semantics.sensitive);
    assert!(
        !format!("{:?}", input.semantics).contains(secret),
        "密码输入框语义不能暴露原文"
    );

    let aria = to_aria_tree(&snapshot).expect("ARIA 镜像");
    let aria_input = aria
        .children
        .iter()
        .find(|node| node.role == "textbox")
        .expect("ARIA 树里应有密码输入框");
    assert_eq!(aria_input.attr("aria-label"), Some("密码"));
}

#[test]
fn password_text_area_receives_form_field_label_and_masks_value() {
    let secret = "correct horse battery staple";
    let field = FormField::new("form.secret-notes").label("敏感备注").child(
        TextArea::new("form.secret-notes.input")
            .password(true)
            .with_text(secret),
    );
    let mut tree = UiTree::new(Box::new(field));
    tree.layout(Size::new(360.0, 240.0), &Mono);

    let snapshot = tree.snapshot();
    let input = snapshot
        .find("form.secret-notes.input")
        .expect("敏感多行输入框必须在语义树里");
    assert_eq!(input.semantics.label, "敏感备注");
    assert!(input.semantics.sensitive);
    assert!(
        !format!("{:?}", input.semantics).contains(secret),
        "敏感多行输入框语义不能暴露原文"
    );
}

fn assert_sensitive_form_field_group(
    field: FormField,
    group_id: &str,
    input_id: &str,
    label: &str,
) {
    assert_eq!(field.role(), Role::FORM_FIELD);
    assert!(
        field.semantics().sensitive,
        "外层 FormField group 必须继承密码子控件的 sensitive"
    );

    let mut tree = UiTree::new(Box::new(field));
    tree.layout(Size::new(360.0, 260.0), &Mono);
    let snapshot = tree.snapshot();

    let group = snapshot
        .find(group_id)
        .expect("FormField group 必须在语义树里");
    assert_eq!(group.role, Role::FORM_FIELD);
    assert!(group.semantics.sensitive, "group 语义必须标记敏感");
    assert_eq!(group.semantics.required, Some(true));
    assert_eq!(group.semantics.invalid, Some(true));

    let input = snapshot.find(input_id).expect("密码输入框必须在语义树里");
    assert_eq!(input.semantics.label, label);
    assert_eq!(input.semantics.required, Some(true));
    assert_eq!(input.semantics.invalid, Some(true));
    assert!(input.semantics.sensitive);

    let snapshot_json = tree.snapshot_json();
    let group_json = find_json(&snapshot_json, group_id).expect("RPC 快照里应有 FormField group");
    let description = group_json
        .get("description")
        .and_then(Json::as_str)
        .expect("RPC 快照应暴露 group description");
    assert_eq!(
        description, SNAPSHOT_REDACTED_PLACEHOLDER,
        "RPC 快照必须使用固定占位，而不是回传敏感错误文案"
    );
    assert!(!description.contains(SENSITIVE_FORM_ERROR_901));

    let props = group_json.get("props").expect("RPC 快照应暴露 group props");
    assert!(
        props.get("error").is_none(),
        "group props 不得含原始 error：{}",
        props.dump()
    );
    assert!(!props.dump().contains(SENSITIVE_FORM_ERROR_901));

    let (update, _map) = to_tree_update_with_map(tree.snapshot());
    let ak_group = update
        .nodes
        .iter()
        .find(|(_, node)| node.role() == AkRole::Group)
        .map(|(_, node)| node)
        .expect("FormField 应映射为 AccessKit Group");
    assert_eq!(
        ak_group.description(),
        Some(SENSITIVE_VALUE_PLACEHOLDER),
        "AccessKit group description 必须固定脱敏"
    );

    let aria = to_aria_tree(&snapshot).expect("ARIA 镜像");
    assert_eq!(aria.role, "group");
    assert_eq!(
        aria.attr("aria-description"),
        Some(SENSITIVE_VALUE_PLACEHOLDER),
        "ARIA group 描述必须固定脱敏"
    );
}

#[test]
fn sensitive_password_text_input_group_semantics_are_redacted() {
    let field = FormField::new("form.password")
        .label("密码")
        .required(true)
        .help_text("用于登录")
        .error(SENSITIVE_FORM_ERROR_901)
        .child(
            TextInput::new("form.password.input")
                .password(true)
                .with_text("hunter2"),
        );
    assert_sensitive_form_field_group(field, "form.password", "form.password.input", "密码");
}

#[test]
fn sensitive_password_text_area_group_semantics_are_redacted() {
    let field = FormField::new("form.secret-notes")
        .label("敏感备注")
        .required(true)
        .help_text("用于补充说明")
        .error(SENSITIVE_FORM_ERROR_901)
        .child(
            TextArea::new("form.secret-notes.input")
                .password(true)
                .with_text("hunter2"),
        );
    assert_sensitive_form_field_group(
        field,
        "form.secret-notes",
        "form.secret-notes.input",
        "敏感备注",
    );
}

fn find_json<'a>(node: &'a Json, id: &str) -> Option<&'a Json> {
    if node.get("id").and_then(Json::as_str) == Some(id) {
        return Some(node);
    }
    let Json::Arr(children) = node.get("children")? else {
        return None;
    };
    children.iter().find_map(|child| find_json(child, id))
}

#[test]
fn rpc_snapshot_applies_field_metadata_to_child() {
    let mut tree = UiTree::new(Box::new(
        FormField::new("form.email")
            .label("邮箱")
            .required(true)
            .help_text("用于接收登录通知")
            .error("格式不正确")
            .child(TextInput::new("form.email.input")),
    ));
    tree.layout(Size::new(360.0, 200.0), &Mono);

    let snapshot = tree.snapshot_json();
    let input = find_json(&snapshot, "form.email.input").expect("RPC 快照里应有输入控件");
    assert_eq!(
        input.get("label").and_then(Json::as_str),
        Some("邮箱"),
        "RPC get_tree 也应看到字段名投影"
    );
    assert_eq!(
        input.get("required").and_then(Json::as_bool),
        Some(true),
        "RPC 快照必须暴露必填状态"
    );
    assert_eq!(
        input.get("invalid").and_then(Json::as_bool),
        Some(true),
        "RPC 快照必须暴露无效状态"
    );
    let description = input
        .get("description")
        .and_then(Json::as_str)
        .expect("RPC 快照应暴露描述");
    assert!(description.contains("用于接收登录通知"));
    assert!(description.contains("格式不正确"));

    // RPC 快照走同一份投影，也必须穿过容器。
    let mut nested_tree = UiTree::new(Box::new(
        FormField::new("form.nested")
            .label("密码")
            .required(true)
            .error("不能为空")
            .child(
                Flex::column("form.nested.outer").push(Box::new(
                    Flex::column("form.nested.inner")
                        .push(Box::new(TextInput::new("form.nested.input"))),
                )),
            ),
    ));
    nested_tree.layout(Size::new(360.0, 200.0), &Mono);
    let nested_snapshot = nested_tree.snapshot_json();
    let nested_input =
        find_json(&nested_snapshot, "form.nested.input").expect("RPC 快照里应有嵌套输入框");
    assert_eq!(
        nested_input.get("label").and_then(Json::as_str),
        Some("密码")
    );
    assert_eq!(
        nested_input.get("required").and_then(Json::as_bool),
        Some(true)
    );
    assert_eq!(
        nested_input.get("invalid").and_then(Json::as_bool),
        Some(true)
    );
    assert!(nested_input
        .get("description")
        .and_then(Json::as_str)
        .is_some_and(|text| text.contains("不能为空")));
    for wrapper in ["form.nested.outer", "form.nested.inner"] {
        let node = find_json(&nested_snapshot, wrapper).expect("RPC 快照里应有容器");
        assert_eq!(
            node.get("label").and_then(Json::as_str),
            Some(""),
            "{wrapper} 不应截获字段元数据"
        );
    }
}
