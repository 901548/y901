//! Form：跨字段校验、错误汇总与首个无效字段聚焦。
//!
//! [`Form`] 是**控制器**，不是 `Widget`，不参与布局；应用把它留在 `Host` 里，
//! 在提交命令中读取各输入控件的值、运行校验，再把结果写回一棵 `UiTree`：
//!
//! ```
//! use y901_widgets::Form;
//!
//! let mut form = Form::new()
//!     .field("form.name")
//!     .field("form.email");
//! let report = form.validate(|v| {
//!     v.required("form.name", "", "请输入姓名");
//!     v.ensure("form.email", "a@b".contains('@'), "邮箱格式不正确");
//! });
//! assert_eq!(report.errors().len(), 1);
//! assert_eq!(report.errors()[0].field(), "form.name");
//! ```
//!
//! 设计边界：
//!
//! - **不读取具体输入控件**：值由应用提供，因此密码原文、业务类型与自定义控件
//!   都不需要进入框架；
//! - **不复制输入状态**：`Form` 只保存字段顺序和最近一次校验报告，避免双向绑定；
//! - **写回 `FormField`**：错误文案、无效态、帮助语义仍由现有 `FormField` 负责；
//! - **提交前一步完成**：`validate_and_apply` 失败时自动聚焦首个可聚焦的无效字段，
//!   应用只需在返回 `false` 时中止提交；
//! - **实时校验不抢焦点**：输入过程中调用 [`Form::apply_without_focus`]，只写回
//!   错误状态；提交路径再显式调用 [`Form::apply`] 或 [`Form::focus_first_invalid`]。
//!
//! 典型提交路径：
//!
//! ```no_run
//! use y901_ui::UiTree;
//! use y901_widgets::{Form, TextInput};
//!
//! fn submit(form: &mut Form, tree: &mut UiTree) -> bool {
//!     let email = tree
//!         .node_as_mut::<TextInput>("form.email.input")
//!         .map(|input| input.text().to_string())
//!         .unwrap_or_default();
//!     form.validate_and_apply(tree, |v| {
//!         v.required("form.email", &email, "请输入邮箱");
//!         v.ensure("form.email", email.contains('@'), "邮箱格式不正确");
//!     })
//! }
//! ```

use y901_ui::{Json, UiTree};

use crate::FormField;

/// 单个字段的校验错误。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormFieldError {
    field: String,
    message: String,
}

impl FormFieldError {
    /// 对应的 `FormField` 节点 id。
    pub fn field(&self) -> &str {
        &self.field
    }

    /// 面向用户的错误文案。
    pub fn message(&self) -> &str {
        &self.message
    }
}

/// 一次表单校验的不可变结果。
///
/// 同一字段只保留最早记录的错误；错误顺序优先遵循 [`Form::field`] 的注册顺序，
/// 未注册字段的额外错误按首次出现顺序追加。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FormReport {
    errors: Vec<FormFieldError>,
}

impl FormReport {
    /// 是否全部字段通过校验。
    pub fn is_valid(&self) -> bool {
        self.errors.is_empty()
    }

    /// 错误数量（每个字段最多一条）。
    pub fn len(&self) -> usize {
        self.errors.len()
    }

    /// 是否没有错误。
    pub fn is_empty(&self) -> bool {
        self.errors.is_empty()
    }

    /// 按字段顺序返回全部错误。
    pub fn errors(&self) -> &[FormFieldError] {
        &self.errors
    }

    /// 第一条错误；提交失败后常用它生成状态栏文案。
    pub fn first_error(&self) -> Option<&FormFieldError> {
        self.errors.first()
    }

    /// 按字段顺序遍历错误文案。
    pub fn messages(&self) -> impl Iterator<Item = &str> {
        self.errors.iter().map(FormFieldError::message)
    }

    /// 用中文分号连接全部错误文案；无错误时返回空串。
    pub fn summary(&self) -> String {
        self.summary_with("；")
    }

    /// 用指定分隔符连接全部错误文案；无错误时返回空串。
    pub fn summary_with(&self, separator: &str) -> String {
        self.messages().collect::<Vec<_>>().join(separator)
    }

    /// 稳定 JSON 投影，便于转发到命令、日志或开发者调试面板。
    ///
    /// 形状：`{"valid": bool, "count": usize, "errors": [{"field", "message"}]}`。
    pub fn to_json(&self) -> Json {
        let errors = self
            .errors
            .iter()
            .map(|error| {
                Json::obj()
                    .set("field", error.field.clone())
                    .set("message", error.message.clone())
            })
            .collect::<Vec<_>>();
        Json::obj()
            .set("valid", self.is_valid())
            .set("count", self.errors.len())
            .set("errors", errors)
    }
}

/// 表单级校验控制器。
///
/// `Form` 不持有控件、不读取值，只按注册顺序汇总应用提供的校验结果。
/// 字段 id 必须指向 `FormField` 节点；应用可以在提交路径中直接调用
/// [`Form::validate_and_apply`]，也可以分开调用 [`Form::validate`] 与
/// [`Form::apply`]。
#[derive(Clone, Debug, Default)]
pub struct Form {
    fields: Vec<String>,
    report: FormReport,
    /// 上一次写回树里的字段集合；用于在后续校验通过时清除已消失的旧错误。
    applied: Vec<String>,
}

impl Form {
    /// 创建空表单。先通过 [`Form::field`] 注册字段顺序。
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册一个字段（`FormField` 节点 id），决定错误汇总与聚焦优先级。
    ///
    /// 空/仅空白 id 与重复 id 会被忽略；重复注册不会改变顺序。
    pub fn field(mut self, field_id: impl Into<String>) -> Self {
        self.add_field(field_id);
        self
    }

    /// 运行时注册字段；返回是否实际加入（空/仅空白 id 或重复 id 返回 `false`）。
    pub fn add_field(&mut self, field_id: impl Into<String>) -> bool {
        let field_id = field_id.into();
        if field_id.trim().is_empty() || self.fields.iter().any(|field| field == &field_id) {
            return false;
        }
        self.fields.push(field_id);
        true
    }

    /// 已注册字段（按校验与聚焦顺序）。
    pub fn fields(&self) -> &[String] {
        &self.fields
    }

    /// 最近一次校验报告；从未校验时为“无错误”。
    pub fn report(&self) -> &FormReport {
        &self.report
    }

    /// 清空校验报告，但**不修改已挂载控件**；下一次写回（[`Form::apply`] 或
    /// [`Form::apply_without_focus`]）才会清除控件上的旧错误。
    pub fn clear(&mut self) {
        self.report = FormReport::default();
    }

    /// 清空报告并立即把“无错误”写回树，同时聚焦保持不动。
    pub fn reset(&mut self, tree: &mut UiTree) {
        self.clear();
        self.apply_without_focus(tree);
    }

    /// 运行一次校验并替换上一份报告。
    ///
    /// 回调中的 [`FormValidation`] 不借用 `UiTree`，因此应用可以先用
    /// `tree.node_as_mut` 读取值，再把校验交给本方法。
    pub fn validate(&mut self, validate: impl FnOnce(&mut FormValidation<'_>)) -> &FormReport {
        let mut validation = FormValidation {
            order: &self.fields,
            errors: Vec::new(),
        };
        validate(&mut validation);
        self.report = validation.finish();
        &self.report
    }

    /// 把当前报告写回各 `FormField`，**不改变键盘焦点**。
    ///
    /// 适合输入过程中的实时校验：错误文案与无效态会更新，字段高度变化时仍会
    /// 请求重排与重绘，但不会因为校验失败而把焦点拉回第一个错误字段。
    /// 报告未变化时是幂等的，不会重复请求重排。
    pub fn apply_without_focus(&mut self, tree: &mut UiTree) {
        let _ = self.write_report(tree);
    }

    /// 把当前报告写回各 `FormField`，并聚焦首个可聚焦的无效字段。
    ///
    /// 返回实际获得焦点的目标 id；无错误、目标不存在或全部目标不可聚焦时返回
    /// `None`。只有本次写回真的改变了字段状态时才尝试聚焦，因此重复调用
    /// `apply` 不会反复抢走用户已经移开的焦点。错误显隐会影响字段高度，字段
    /// 状态变化时仍会请求真实重排与重绘。提交场景若需要在错误状态未变化时也
    /// 重新聚焦，请显式调用 [`Form::focus_first_invalid`]。
    pub fn apply(&mut self, tree: &mut UiTree) -> Option<String> {
        if self.write_report(tree) {
            self.focus_first_invalid(tree)
        } else {
            None
        }
    }

    /// 把报告写回树；返回字段错误状态是否真的发生变化。
    fn write_report(&mut self, tree: &mut UiTree) -> bool {
        let mut affected = self.fields.clone();
        for error in self.report.errors() {
            push_unique(&mut affected, &error.field);
        }
        for field in &self.applied {
            push_unique(&mut affected, field);
        }

        let mut changed = false;
        for field_id in &affected {
            let message = self
                .report
                .errors()
                .iter()
                .find(|error| error.field() == field_id)
                .map(FormFieldError::message);
            let Some(field) = tree.node_as_mut::<FormField>(field_id) else {
                continue;
            };
            let dirty = match message {
                Some(message) => field.error_text() != Some(message) || !field.is_invalid(),
                None => field.error_text().is_some() || field.is_invalid(),
            };
            if !dirty {
                continue;
            }
            match message {
                Some(message) => field.set_error(message),
                None => field.clear_error(),
            }
            // `FormField::set_error` / `clear_error` 只递增自身版本；根布局缓存
            // 仍会命中，必须把变化字段及其祖先标脏，下一次 layout 才会重新测量。
            tree.mark_layout_dirty(field_id);
            changed = true;
        }
        self.applied = affected;

        if changed {
            tree.request_layout();
            tree.invalidate_all();
        }
        changed
    }

    /// 聚焦首个**可聚焦**的无效字段，但不写回错误状态。
    ///
    /// 返回实际获得焦点的目标 id；报告有效、目标不存在、字段内没有可用焦点
    /// 目标，或模态作用域/焦点守卫拒绝时返回 `None`。
    ///
    /// 字段内部没有可用 `focus_target` 时会继续尝试后续错误字段；一旦某个
    /// 目标存在但 `set_focus` 返回 `false`（焦点事件 veto、模态作用域等），
    /// 立即停止，避免对同一旧焦点反复派发失焦与回滚。
    pub fn focus_first_invalid(&self, tree: &mut UiTree) -> Option<String> {
        for error in self.report.errors() {
            let target = tree
                .node_as_mut::<FormField>(error.field())
                .and_then(|field| field.focus_target().map(str::to_string));
            let Some(target) = target else {
                continue;
            };
            return tree
                .set_focus(Some(target.clone()))
                .is_ok()
                .then_some(target);
        }
        None
    }

    /// 校验、写回并返回是否通过，是提交命令的推荐入口。
    ///
    /// 返回 `false` 时界面已经显示全部字段错误，并已尝试聚焦首个可聚焦的无效
    /// 字段；应用应直接中止提交。返回 `true` 时旧错误会被清除，但当前焦点不变。
    pub fn validate_and_apply(
        &mut self,
        tree: &mut UiTree,
        validate: impl FnOnce(&mut FormValidation<'_>),
    ) -> bool {
        self.validate(validate);
        let valid = self.report.is_valid();
        self.apply_without_focus(tree);
        if !valid {
            let _ = self.focus_first_invalid(tree);
        }
        valid
    }
}

/// 校验回调的写入接口。
///
/// 同一字段只接受第一次记录的错误；后续针对该字段的调用会被忽略，因此可以
/// 把“必填、长度、格式”按优先级连续写出。空/仅空白字段 id 或错误文案会被忽略。
pub struct FormValidation<'a> {
    order: &'a [String],
    errors: Vec<FormFieldError>,
}

impl FormValidation<'_> {
    /// 记录一条字段错误；空字段 id、空或仅空白文案与同字段重复错误会被忽略。
    pub fn error(&mut self, field: impl Into<String>, message: impl Into<String>) {
        let field = field.into();
        let message = message.into();
        if field.trim().is_empty()
            || message.trim().is_empty()
            || self.errors.iter().any(|error| error.field == field)
        {
            return;
        }
        self.errors.push(FormFieldError { field, message });
    }

    /// `value.trim()` 为空时记录错误。
    pub fn required(&mut self, field: impl Into<String>, value: &str, message: impl Into<String>) {
        if value.trim().is_empty() {
            self.error(field, message);
        }
    }

    /// `valid == false` 时记录错误；适合表达任意谓词。
    pub fn ensure(&mut self, field: impl Into<String>, valid: bool, message: impl Into<String>) {
        if !valid {
            self.error(field, message);
        }
    }

    /// 按 Unicode scalar（`char`）数检查最小长度，不拆分 grapheme cluster；
    /// `min == 0` 永远通过。
    pub fn min_chars(
        &mut self,
        field: impl Into<String>,
        value: &str,
        min: usize,
        message: impl Into<String>,
    ) {
        if value.chars().count() < min {
            self.error(field, message);
        }
    }

    /// 按 Unicode scalar（`char`）数检查最大长度，不拆分 grapheme cluster。
    pub fn max_chars(
        &mut self,
        field: impl Into<String>,
        value: &str,
        max: usize,
        message: impl Into<String>,
    ) {
        if value.chars().count() > max {
            self.error(field, message);
        }
    }

    fn finish(self) -> FormReport {
        let mut used = vec![false; self.errors.len()];
        let mut errors = Vec::with_capacity(self.errors.len());
        for field in self.order {
            for (index, error) in self.errors.iter().enumerate() {
                if !used[index] && &error.field == field {
                    used[index] = true;
                    errors.push(error.clone());
                }
            }
        }
        for (index, error) in self.errors.into_iter().enumerate() {
            if !used[index] {
                errors.push(error);
            }
        }
        FormReport { errors }
    }
}

fn push_unique(fields: &mut Vec<String>, field: &str) {
    if !fields.iter().any(|existing| existing == field) {
        fields.push(field.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_ui::layout::Flex;
    use y901_ui::{Size, TextMetrics, TextStyle};

    use crate::{Button, FormField, TextLabel};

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

    fn layout(tree: &mut UiTree) {
        tree.layout(Size::new(600.0, 400.0), &Metrics);
    }

    fn sample_tree() -> UiTree {
        let root = Flex::column("form.root")
            .push(Box::new(
                FormField::new("form.name")
                    .label("Name")
                    .child(Button::new("form.name.input", "Name")),
            ))
            .push(Box::new(
                FormField::new("form.email")
                    .label("Email")
                    .child(Button::new("form.email.input", "Email")),
            ));
        let mut tree = UiTree::new(Box::new(root));
        layout(&mut tree);
        tree
    }

    fn field_state(tree: &mut UiTree, id: &str) -> (bool, Option<String>) {
        let field = tree
            .node_as_mut::<FormField>(id)
            .unwrap_or_else(|| panic!("缺少 FormField {id}"));
        (field.is_invalid(), field.error_text().map(str::to_string))
    }

    #[test]
    fn validation_orders_registered_fields_then_unregistered_and_deduplicates() {
        let mut form = Form::new().field("email").field("name").field("email");
        assert_eq!(
            form.fields().iter().map(String::as_str).collect::<Vec<_>>(),
            vec!["email", "name"]
        );

        let report = form.validate(|v| {
            v.error("ghost", "extra");
            v.error("name", " ");
            v.error("", "ignored");
            v.required("email", "   ", "required");
            v.required("email", "a@b", "ignored");
            v.ensure("name", false, "name failed");
            v.max_chars("ghost", "abcdef", 3, "duplicate ignored");
            v.error("ghost", "duplicate ignored");
        });

        assert!(!report.is_valid());
        assert_eq!(report.len(), 3);
        assert_eq!(
            report.first_error().map(FormFieldError::field),
            Some("email")
        );
        assert_eq!(
            report.messages().collect::<Vec<_>>(),
            vec!["required", "name failed", "extra"]
        );
        assert_eq!(report.summary(), "required；name failed；extra");
        assert_eq!(report.summary_with(" | "), "required | name failed | extra");
        let json = report.to_json();
        assert_eq!(json.get("valid").and_then(Json::as_bool), Some(false));
        assert_eq!(json.get("count").and_then(Json::as_f64), Some(3.0));

        let cleared = form.validate(|v| {
            v.ensure("email", true, "unused");
            v.ensure("name", true, "unused");
        });
        assert!(cleared.is_valid());
        assert!(cleared.is_empty());
        assert!(cleared.messages().next().is_none());
        assert_eq!(cleared.summary(), "");
    }

    #[test]
    fn validators_enforce_length_and_predicate_rules() {
        let mut form = Form::new().field("short").field("long").field("ok");
        let report = form.validate(|v| {
            v.min_chars("short", "ab", 3, "too short");
            v.max_chars("long", "abcd", 3, "too long");
            v.ensure("ok", true, "never recorded");
        });
        assert_eq!(
            report.messages().collect::<Vec<_>>(),
            vec!["too short", "too long"]
        );
    }

    #[test]
    fn apply_writes_errors_idempotently_and_validate_and_apply_refocuses() {
        let mut tree = sample_tree();
        let mut form = Form::new().field("form.name").field("form.email");

        assert_eq!(form.apply(&mut tree), None);
        assert_eq!(field_state(&mut tree, "form.name"), (false, None));
        assert_eq!(field_state(&mut tree, "form.email"), (false, None));

        form.validate(|v| {
            v.error("form.name", "Required");
            v.error("form.email", "Bad email");
        });
        assert_eq!(form.apply(&mut tree).as_deref(), Some("form.name.input"));
        assert_eq!(tree.focus(), Some("form.name.input"));
        assert_eq!(
            field_state(&mut tree, "form.name"),
            (true, Some("Required".to_string()))
        );
        assert_eq!(
            field_state(&mut tree, "form.email"),
            (true, Some("Bad email".to_string()))
        );

        assert!(tree.set_focus(Some("form.email.input".to_string())).is_ok());
        assert_eq!(
            form.apply(&mut tree),
            None,
            "报告未变化时 apply 不得反复抢走焦点"
        );
        assert_eq!(tree.focus(), Some("form.email.input"));

        assert!(!form.validate_and_apply(&mut tree, |v| {
            v.error("form.email", "Bad email");
            v.error("form.name", "Required");
        }));
        assert_eq!(
            tree.focus(),
            Some("form.name.input"),
            "提交入口即使错误未变化也应聚焦首个无效字段"
        );

        assert!(form.validate_and_apply(&mut tree, |_| {}));
        assert_eq!(tree.focus(), Some("form.name.input"));
        assert_eq!(field_state(&mut tree, "form.name"), (false, None));
        assert_eq!(field_state(&mut tree, "form.email"), (false, None));
    }

    #[test]
    fn apply_skips_fields_without_focus_targets_and_ignores_missing_nodes() {
        let root = Flex::column("form.root")
            .push(Box::new(
                FormField::new("form.label")
                    .label("Label")
                    .child(TextLabel::new("form.label.text", "Label")),
            ))
            .push(Box::new(
                FormField::new("form.input")
                    .label("Input")
                    .child(Button::new("form.input.control", "Input")),
            ));
        let mut tree = UiTree::new(Box::new(root));
        layout(&mut tree);
        let mut form = Form::new().field("form.label").field("form.input");

        form.validate(|v| {
            v.error("form.label", "first but not focusable");
            v.error("form.input", "second");
        });
        assert_eq!(form.apply(&mut tree).as_deref(), Some("form.input.control"));
        assert_eq!(tree.focus(), Some("form.input.control"));

        form.validate(|v| v.error("form.missing", "not mounted"));
        assert_eq!(form.apply(&mut tree), None);
    }

    #[test]
    fn clear_keeps_mounted_errors_until_next_apply() {
        let mut tree = sample_tree();
        let mut form = Form::new().field("form.name");
        form.validate(|v| v.error("form.name", "Required"));
        let _ = form.apply(&mut tree);
        assert_eq!(
            field_state(&mut tree, "form.name"),
            (true, Some("Required".to_string()))
        );

        form.clear();
        assert!(form.report().is_valid());
        assert_eq!(
            field_state(&mut tree, "form.name"),
            (true, Some("Required".to_string())),
            "clear 只清报告，不直接修改已挂载控件"
        );

        form.apply_without_focus(&mut tree);
        assert_eq!(field_state(&mut tree, "form.name"), (false, None));

        form.validate(|v| v.error("form.name", "Again"));
        let _ = form.apply(&mut tree);
        form.reset(&mut tree);
        assert!(form.report().is_valid());
        assert_eq!(field_state(&mut tree, "form.name"), (false, None));
    }
}
