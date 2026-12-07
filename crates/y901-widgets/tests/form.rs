//! Form 聚合校验控制器的行为契约。

use std::cell::RefCell;
use std::rc::Rc;

use y901_ui::layout::LayoutCache;
use y901_ui::{
    Constraints, EventCtx, EventResult, Flex, Rect, RenderCtx, Size, TextMetrics, TextStyle,
    UiEvent, UiTree, Widget,
};
use y901_widgets::{Form, FormField, FormReport, TextInput, TextLabel};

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

fn field(id: &str, label: &str, input: &str) -> FormField {
    FormField::new(id)
        .label(label)
        .required(true)
        .child(TextInput::new(input))
}

type FocusLog = Rc<RefCell<Vec<(&'static str, bool)>>>;

struct FocusProbe {
    id: &'static str,
    rect: Rect,
    veto_focus: bool,
    log: FocusLog,
}

impl FocusProbe {
    fn new(id: &'static str, log: FocusLog, veto_focus: bool) -> Self {
        Self {
            id,
            rect: Rect::ZERO,
            veto_focus,
            log,
        }
    }
}

impl Widget for FocusProbe {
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

    fn focusable(&self) -> bool {
        true
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if let UiEvent::Focus(focused) = event {
            self.log.borrow_mut().push((self.id, *focused));
            if *focused && self.veto_focus {
                ctx.veto_focus();
            }
            ctx.allow_propagation();
            return EventResult::Redraw;
        }
        EventResult::Ignored
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
}

fn tree_with(children: Vec<Box<dyn Widget>>) -> UiTree {
    let mut root = Flex::column("root");
    for child in children {
        root.push_boxed(child);
    }
    let mut tree = UiTree::new(Box::new(root));
    tree.layout(Size::new(480.0, 640.0), &Mono);
    tree
}

#[test]
fn report_orders_registered_fields_and_keeps_first_error_per_field() {
    let mut form = Form::new();
    assert!(form.add_field("form.email"));
    assert!(form.add_field("form.name"));
    assert!(!form.add_field("form.name"), "重复注册不得改变顺序");
    assert!(!form.add_field(""), "空字段 id 必须被忽略");
    assert!(!form.add_field(" \t\n"), "仅空白字段 id 必须被忽略");
    assert!(form.add_field("form.password"));
    let report = form.validate(|v| {
        v.error("form.name", "name first");
        v.required("form.name", "", "name second");
        v.error("form.email", "email first");
        v.error("form.email", "email second");
        v.error("form.password", "");
        v.error("form.unknown", "unknown");
    });

    let fields = report
        .errors()
        .iter()
        .map(|error| error.field())
        .collect::<Vec<_>>();
    assert_eq!(
        fields,
        vec!["form.email", "form.name", "form.unknown"],
        "注册字段按表单顺序汇总；同一字段保留首错；未知字段追加"
    );
    assert_eq!(report.errors()[0].message(), "email first");
    assert_eq!(report.errors()[1].message(), "name first");
    assert_eq!(report.errors()[2].message(), "unknown");
    assert_eq!(report.len(), 3);
    assert!(!report.is_empty());
}

#[test]
fn validation_helpers_trim_required_and_count_unicode_chars() {
    let mut form = Form::new()
        .field("form.name")
        .field("form.code")
        .field("form.note");
    let report = form.validate(|v| {
        v.required("form.name", " \t\n　 ", "不能为空");
        v.min_chars("form.code", "张三", 3, "至少 3 个字符");
        v.max_chars("form.note", "abcdef", 5, "最多 5 个字符");
        v.ensure("form.note", false, "被后续同字段错误忽略");
    });

    assert_eq!(report.errors().len(), 3);
    assert_eq!(report.errors()[0].message(), "不能为空");
    assert_eq!(
        report.errors()[1].message(),
        "至少 3 个字符",
        "两字中文按 chars 计数而不是 UTF-8 字节数"
    );
    assert_eq!(report.errors()[2].message(), "最多 5 个字符");
    assert_eq!(report.first_error().unwrap().field(), "form.name");
}

#[test]
fn validate_replaces_report_and_empty_messages_are_ignored() {
    let mut form = Form::new().field("form.name");
    assert!(
        form.validate(|v| v.error("form.name", "")).is_valid(),
        "空错误文案不得制造无法显示的错误"
    );
    assert!(
        form.validate(|v| v.error("form.name", " \t\n")).is_valid(),
        "仅空白错误文案不得制造不可见的无效态"
    );
    assert!(!form.validate(|v| v.error("form.name", "旧错误")).is_valid());

    let report = form.validate(|_| {});
    assert!(report.is_valid());
    assert!(report.errors().is_empty());
    assert_eq!(report.summary(), "");
}

#[test]
fn apply_writes_errors_focuses_first_invalid_and_clears_after_success() {
    let mut tree = tree_with(vec![
        Box::new(field("form.name", "姓名", "form.name.input")),
        Box::new(field("form.email", "邮箱", "form.email.input")),
    ]);
    tree.take_layout_request();
    let initial_name_h = tree.find("form.name").expect("姓名字段必须存在").rect().h;

    let mut form = Form::new().field("form.email").field("form.name");
    form.validate(|v| {
        v.error("form.name", "请输入姓名");
        v.error("form.email", "邮箱格式不正确");
    });
    let focused = form.apply(&mut tree);

    assert_eq!(
        focused.as_deref(),
        Some("form.email.input"),
        "焦点必须按表单字段顺序进入首个无效字段"
    );
    assert_eq!(tree.focus(), Some("form.email.input"));
    assert!(tree.take_layout_request(), "错误显隐变化必须请求重排");
    tree.layout(Size::new(480.0, 640.0), &Mono);
    let invalid_name_h = tree.find("form.name").expect("姓名字段必须存在").rect().h;
    assert!(
        invalid_name_h > initial_name_h + 0.01,
        "错误文案出现后必须真正重排并增加字段高度：{initial_name_h} -> {invalid_name_h}"
    );
    for field_id in ["form.name", "form.email"] {
        let semantics = tree.find(field_id).expect("字段必须存在").semantics();
        assert_eq!(semantics.invalid, Some(true));
        assert!(
            semantics.description.contains("格式不正确")
                || semantics.description.contains("请输入姓名")
        );
    }
    let snapshot = tree.snapshot();
    let email_semantics = snapshot
        .find("form.email.input")
        .expect("输入框必须存在")
        .semantics
        .clone();
    assert_eq!(email_semantics.invalid, Some(true));
    assert!(email_semantics.description.contains("邮箱格式不正确"));

    assert!(
        form.validate_and_apply(&mut tree, |_| {}),
        "重新校验无错误时应返回通过"
    );
    assert!(form.report().is_valid());
    assert!(tree.take_layout_request(), "清除错误也必须请求重排");
    tree.layout(Size::new(480.0, 640.0), &Mono);
    let valid_name_h = tree.find("form.name").expect("姓名字段必须存在").rect().h;
    assert!(
        (valid_name_h - initial_name_h).abs() < 0.01,
        "清除错误后字段必须恢复到原始高度：{initial_name_h} -> {valid_name_h}"
    );
    for field_id in ["form.name", "form.email"] {
        let node = tree.find(field_id).expect("字段必须存在");
        assert_eq!(node.semantics().invalid, Some(false));
        assert!(node.semantics().description.is_empty());
    }
    assert_eq!(
        tree.focus(),
        Some("form.email.input"),
        "校验通过时不得抢走当前焦点"
    );

    let _ = form.apply(&mut tree);
    assert!(
        !tree.take_layout_request(),
        "报告和字段状态都未变化时 apply 必须幂等，不重复请求重排"
    );
    assert!(
        !form.validate_and_apply(&mut tree, |v| v.error("form.name", "请输入姓名")),
        "validate_and_apply 在校验失败时必须返回 false"
    );
    assert_eq!(
        tree.focus(),
        Some("form.name.input"),
        "提交失败后焦点必须进入首个无效字段"
    );
}

#[test]
fn apply_without_focus_updates_errors_and_layout_but_keeps_focus() {
    let mut tree = tree_with(vec![
        Box::new(field("form.name", "姓名", "form.name.input")),
        Box::new(field("form.email", "邮箱", "form.email.input")),
    ]);
    tree.take_layout_request();
    let initial_name_h = tree.find("form.name").expect("姓名字段必须存在").rect().h;
    assert!(tree.set_focus(Some("form.email.input".to_string())).is_ok());

    let mut form = Form::new().field("form.name");
    form.validate(|v| v.error("form.name", "请输入姓名"));
    form.apply_without_focus(&mut tree);

    assert_eq!(
        tree.focus(),
        Some("form.email.input"),
        "实时写回不得改变当前焦点"
    );
    assert!(tree.take_layout_request(), "错误显隐变化必须请求重排");
    tree.layout(Size::new(480.0, 640.0), &Mono);
    let invalid_name_h = tree.find("form.name").expect("姓名字段必须存在").rect().h;
    assert!(
        invalid_name_h > initial_name_h + 0.01,
        "错误文案出现后必须真实增加字段高度：{initial_name_h} -> {invalid_name_h}"
    );
    assert_eq!(
        tree.find("form.name")
            .expect("姓名字段必须存在")
            .semantics()
            .invalid,
        Some(true)
    );

    form.apply_without_focus(&mut tree);
    assert!(
        !tree.take_layout_request(),
        "报告未变化时 apply_without_focus 必须幂等"
    );
    assert_eq!(tree.focus(), Some("form.email.input"));
}

#[test]
fn repeated_apply_keeps_user_focus_but_explicit_focus_moves_it() {
    let mut tree = tree_with(vec![
        Box::new(field("form.name", "姓名", "form.name.input")),
        Box::new(field("form.email", "邮箱", "form.email.input")),
    ]);
    let mut form = Form::new().field("form.name");
    form.validate(|v| v.error("form.name", "请输入姓名"));

    assert_eq!(
        form.apply(&mut tree).as_deref(),
        Some("form.name.input"),
        "首次状态变化应聚焦首个无效字段"
    );
    assert_eq!(
        form.apply(&mut tree),
        None,
        "错误状态未变化时重复 apply 不应再次聚焦"
    );

    assert!(tree.set_focus(Some("form.email.input".to_string())).is_ok());
    assert_eq!(
        form.apply(&mut tree),
        None,
        "用户移开焦点后重复 apply 不得把焦点抢回错误字段"
    );
    assert_eq!(tree.focus(), Some("form.email.input"));

    assert_eq!(
        form.focus_first_invalid(&mut tree).as_deref(),
        Some("form.name.input"),
        "显式 focus_first_invalid 应重新聚焦错误字段"
    );
    assert_eq!(tree.focus(), Some("form.name.input"));

    assert!(tree.set_focus(Some("form.email.input".to_string())).is_ok());
    assert!(
        !form.validate_and_apply(&mut tree, |v| v.error("form.name", "请输入姓名")),
        "提交校验失败必须返回 false"
    );
    assert_eq!(
        tree.focus(),
        Some("form.name.input"),
        "提交路径即使错误文案未变化也应显式聚焦首个无效字段"
    );
}

#[test]
fn apply_skips_missing_and_non_focusable_fields_then_focuses_next_invalid() {
    let mut static_field = FormField::new("form.static")
        .label("说明")
        .child(TextLabel::new("form.static.text", "不可聚焦字段"));
    let size = static_field.measure(
        &Mono,
        Constraints::loose(Size::new(480.0, 300.0)),
        &mut LayoutCache::new(),
    );
    static_field.arrange(
        Rect::new(0.0, 0.0, 480.0, size.h),
        &Mono,
        &mut LayoutCache::new(),
    );

    let mut tree = tree_with(vec![
        Box::new(static_field),
        Box::new(field("form.extra", "备注", "form.extra.input")),
        Box::new(field("form.email", "邮箱", "form.email.input")),
    ]);
    let mut form = Form::new()
        .field("form.missing")
        .field("form.static")
        .field("form.email");
    form.validate(|v| {
        v.error("form.missing", "不存在");
        v.error("form.static", "没有可聚焦控件");
        v.error("form.extra", "未注册字段仍要写回");
        v.error("form.email", "邮箱错误");
    });

    assert_eq!(form.apply(&mut tree).as_deref(), Some("form.email.input"));
    assert_eq!(form.report().len(), 4, "写回失败不得丢报告");
    assert_eq!(
        tree.find("form.extra").unwrap().semantics().invalid,
        Some(true),
        "未注册但存在的 FormField 仍应收到错误写回"
    );

    form.clear();
    assert_eq!(
        tree.find("form.extra").unwrap().semantics().invalid,
        Some(true),
        "clear 只清报告，不应在 apply 前直接改控件"
    );
    let _ = form.apply(&mut tree);
    assert_eq!(
        tree.find("form.extra").unwrap().semantics().invalid,
        Some(false),
        "下一次 apply 应清除上一轮写回的旧错误"
    );
}

#[test]
fn form_focus_skips_disabled_invalid_field_and_uses_next_invalid() {
    let mut tree = tree_with(vec![
        Box::new(
            FormField::new("form.disabled")
                .label("禁用字段")
                .required(true)
                .child(TextInput::new("form.disabled.input").disabled(true)),
        ),
        Box::new(field("form.email", "邮箱", "form.email.input")),
    ]);
    let mut form = Form::new().field("form.disabled").field("form.email");
    form.validate(|v| {
        v.error("form.disabled", "禁用字段错误");
        v.error("form.email", "邮箱错误");
    });

    assert_eq!(
        form.apply(&mut tree).as_deref(),
        Some("form.email.input"),
        "首个无效字段的目标被禁用时，Form 必须继续尝试下一个无效字段"
    );
    assert_eq!(tree.focus(), Some("form.email.input"));
    assert_eq!(
        tree.find("form.disabled").unwrap().semantics().invalid,
        Some(true),
        "跳过禁用目标不能跳过错误写回"
    );
}

#[test]
fn focus_first_invalid_stops_after_target_veto_and_rolls_back_once() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let mut tree = tree_with(vec![
        Box::new(FocusProbe::new("old.focus", log.clone(), false)),
        Box::new(
            FormField::new("form.first")
                .label("第一个")
                .required(true)
                .child(FocusProbe::new("form.first.input", log.clone(), true)),
        ),
        Box::new(
            FormField::new("form.second")
                .label("第二个")
                .required(true)
                .child(FocusProbe::new("form.second.input", log.clone(), false)),
        ),
    ]);
    assert!(tree.set_focus(Some("old.focus".to_string())).is_ok());
    log.borrow_mut().clear();

    let mut form = Form::new().field("form.first").field("form.second");
    form.validate(|v| {
        v.error("form.first", "第一个字段错误");
        v.error("form.second", "第二个字段错误");
    });

    assert_eq!(form.apply(&mut tree), None);
    assert_eq!(tree.focus(), Some("old.focus"));
    assert_eq!(
        log.borrow().as_slice(),
        &[
            ("old.focus", false),
            ("form.first.input", true),
            ("old.focus", true),
        ],
        "只应发生一次失焦、否决与回滚，不得再尝试第二个字段"
    );
}

#[test]
fn focus_first_invalid_rechecks_current_focus_against_modal_scope() {
    let mut tree = tree_with(vec![Box::new(field(
        "form.name",
        "姓名",
        "form.name.input",
    ))]);
    assert!(tree.set_focus(Some("form.name.input".to_string())).is_ok());
    assert!(tree.open_modal_popup(
        Box::new(TextLabel::new("modal.text", "不可聚焦")),
        Rect::new(20.0, 20.0, 80.0, 24.0),
    ));
    tree.layout(Size::new(480.0, 640.0), &Mono);
    assert_eq!(tree.focus(), Some("form.name.input"));

    let mut form = Form::new().field("form.name");
    form.validate(|v| v.error("form.name", "请输入姓名"));
    assert_eq!(
        form.focus_first_invalid(&mut tree),
        None,
        "当前焦点 id 与目标相同也必须经过 set_focus 的模态校验"
    );
    assert_eq!(tree.focus(), Some("form.name.input"));
}

#[test]
fn nested_flex_focus_target_is_used_by_form() {
    let nested = FormField::new("form.nested")
        .label("密码")
        .required(true)
        .child(Flex::column("form.nested.outer").push(Box::new(
            Flex::column("form.nested.inner").push(Box::new(TextInput::new("form.nested.input"))),
        )));
    let mut tree = tree_with(vec![Box::new(nested)]);
    let mut form = Form::new().field("form.nested");
    form.validate(|v| v.error("form.nested", "不能为空"));

    assert_eq!(form.apply(&mut tree).as_deref(), Some("form.nested.input"));
    assert_eq!(tree.focus(), Some("form.nested.input"));
    let snapshot = tree.snapshot();
    let semantics = snapshot
        .find("form.nested.input")
        .expect("深层输入框必须存在")
        .semantics
        .clone();
    assert_eq!(semantics.invalid, Some(true));
    assert!(semantics.description.contains("不能为空"));
}

#[test]
fn report_summary_and_json_are_stable() {
    let mut form = Form::new().field("form.name").field("form.email");
    form.validate(|v| {
        v.error("form.name", "请输入姓名");
        v.error("form.email", "邮箱格式不正确");
    });
    let report = form.report();
    assert_eq!(report.summary(), "请输入姓名；邮箱格式不正确");
    assert_eq!(report.summary_with(" | "), "请输入姓名 | 邮箱格式不正确");
    assert_eq!(
        report.messages().collect::<Vec<_>>(),
        vec!["请输入姓名", "邮箱格式不正确"]
    );
    assert_eq!(
        report.to_json().dump(),
        r#"{"valid":false,"count":2,"errors":[{"field":"form.name","message":"请输入姓名"},{"field":"form.email","message":"邮箱格式不正确"}]}"#
    );
    assert_eq!(
        FormReport::default().to_json().dump(),
        r#"{"valid":true,"count":0,"errors":[]}"#
    );
}

#[test]
fn apply_ignores_non_formfield_nodes_and_reset_clears_previous_fields() {
    let mut tree = tree_with(vec![Box::new(field(
        "form.name",
        "姓名",
        "form.name.input",
    ))]);
    let mut form = Form::new().field("root").field("form.name");
    form.validate(|v| v.error("root", "根节点不是字段"));
    assert_eq!(form.apply(&mut tree), None);
    assert!(!tree.take_layout_request());
    assert_eq!(form.report().len(), 1);

    form.validate(|v| v.error("form.name", "旧错误"));
    form.apply(&mut tree);
    assert_eq!(
        tree.find("form.name").unwrap().semantics().invalid,
        Some(true)
    );
    form.reset(&mut tree);
    assert!(form.report().is_valid());
    assert_eq!(
        tree.find("form.name").unwrap().semantics().invalid,
        Some(false)
    );
}

#[test]
fn form_writes_and_focuses_a_field_inside_popup() {
    let mut tree = tree_with(vec![Box::new(TextInput::new("main.focus"))]);
    assert!(tree.open_popup(
        Box::new(field("popup.email", "邮箱", "popup.email.input")),
        Rect::new(20.0, 20.0, 80.0, 24.0),
    ));
    tree.layout(Size::new(480.0, 640.0), &Mono);
    assert_eq!(tree.focus(), Some("popup.email.input"));
    assert!(tree.set_focus(Some("main.focus".to_string())).is_ok());
    assert_eq!(tree.focus(), Some("main.focus"));
    let initial_h = tree
        .popup_rect("popup.email")
        .expect("浮层字段必须已布局")
        .h;

    let mut form = Form::new().field("popup.email");
    form.validate(|v| v.error("popup.email", "邮箱格式不正确"));
    assert_eq!(
        form.apply(&mut tree).as_deref(),
        Some("popup.email.input"),
        "Form 必须能写回并聚焦浮层里的 FormField"
    );
    assert_eq!(tree.focus(), Some("popup.email.input"));

    tree.layout(Size::new(480.0, 640.0), &Mono);
    let invalid_h = tree
        .popup_rect("popup.email")
        .expect("浮层字段必须已布局")
        .h;
    assert!(
        invalid_h > initial_h + 0.01,
        "浮层字段错误文案也必须触发真实重排：{initial_h} -> {invalid_h}"
    );
    let semantics = tree
        .node_semantics("popup.email")
        .expect("浮层字段语义必须存在");
    assert_eq!(semantics.invalid, Some(true));
    assert!(semantics.description.contains("邮箱格式不正确"));
}

#[test]
fn form_does_not_steal_focus_from_modal_popup() {
    let mut tree = tree_with(vec![Box::new(field(
        "form.name",
        "姓名",
        "form.name.input",
    ))]);
    let modal = Flex::column("modal").push(Box::new(TextInput::new("modal.input")));
    assert!(tree.open_modal_popup(Box::new(modal), Rect::new(20.0, 20.0, 80.0, 24.0),));
    tree.layout(Size::new(480.0, 640.0), &Mono);
    assert_eq!(tree.focus(), Some("modal.input"));

    let mut form = Form::new().field("form.name");
    form.validate(|v| v.error("form.name", "请输入姓名"));
    assert_eq!(
        form.apply(&mut tree),
        None,
        "模态浮层打开时不得把焦点抢回主树"
    );
    assert_eq!(tree.focus(), Some("modal.input"));
}
