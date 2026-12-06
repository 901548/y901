//! 表单示例：FormField + Form 聚合校验。
//!
//! 运行：
//! ```text
//! cargo run -p y901-shell --example form_field
//! ```
//!
//! 点“创建账户”会通过 `Form` 一次校验三个输入框：姓名为空、邮箱缺少 `@`
//! 域名或密码短于 8 个字符时，错误会写回对应 `FormField`、同步到语义/无障碍树，
//! 并把焦点交给第一个无效字段。

use y901_runtime::{Host, Options};
use y901_shell::create_runtime;
use y901_ui::{Command, Edges, Flex, FlexItem, Json, UiTree};
use y901_widgets::{Button, Form, FormField, TextInput, TextLabel};

const NAME_FIELD: &str = "form.name";
const NAME_INPUT: &str = "form.name.input";
const EMAIL_FIELD: &str = "form.email";
const EMAIL_INPUT: &str = "form.email.input";
const PASSWORD_FIELD: &str = "form.password";
const PASSWORD_INPUT: &str = "form.password.input";
const STATUS_ID: &str = "form.status";
const SUBMIT_CMD: &str = "form.submit";

struct FormDemo {
    form: Form,
    submits: u32,
}

impl FormDemo {
    fn set_status(tree: &mut UiTree, text: impl Into<String>) {
        if let Some(status) = tree.node_as_mut::<TextLabel>(STATUS_ID) {
            status.set_text(text);
        }
        tree.mark_layout_dirty(STATUS_ID);
        tree.invalidate(STATUS_ID);
    }

    fn submit(&mut self, tree: &mut UiTree) {
        let name = tree
            .node_as_mut::<TextInput>(NAME_INPUT)
            .map(|input| input.text().trim().to_string())
            .unwrap_or_default();
        let email = tree
            .node_as_mut::<TextInput>(EMAIL_INPUT)
            .map(|input| input.text().trim().to_string())
            .unwrap_or_default();
        let password = tree
            .node_as_mut::<TextInput>(PASSWORD_INPUT)
            .map(|input| input.text().to_string())
            .unwrap_or_default();

        let valid = self.form.validate_and_apply(tree, |v| {
            v.required(NAME_FIELD, &name, "请输入姓名");
            v.ensure(
                EMAIL_FIELD,
                email
                    .split_once('@')
                    .is_some_and(|(_, domain)| !domain.trim().is_empty()),
                "邮箱格式不正确",
            );
            v.min_chars(PASSWORD_FIELD, &password, 8, "密码至少需要 8 个字符");
        });

        if !valid {
            let message = self
                .form
                .report()
                .first_error()
                .map(|error| error.message())
                .unwrap_or("请检查输入");
            Self::set_status(tree, format!("校验失败：{message}"));
            return;
        }
        self.submits += 1;
        Self::set_status(
            tree,
            format!("校验通过，已提交 {} 次（{}）", self.submits, email),
        );
    }
}

impl Host for FormDemo {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, tree: &mut UiTree, cmd: Command) -> bool {
        let Command::App { name, .. } = &cmd else {
            return false;
        };
        if name != SUBMIT_CMD {
            return false;
        }
        self.submit(tree);
        true
    }
}

fn build() -> UiTree {
    let name = FormField::new(NAME_FIELD)
        .label("姓名")
        .required(true)
        .help_text("显示在个人资料中的名字")
        .child(
            TextInput::new(NAME_INPUT)
                .placeholder("例如：张三")
                .flex_item(FlexItem::fill()),
        );
    let email = FormField::new(EMAIL_FIELD)
        .label("邮箱")
        .required(true)
        .help_text("用于登录与接收通知")
        .child(
            TextInput::new(EMAIL_INPUT)
                .placeholder("name@example.com")
                .flex_item(FlexItem::fill()),
        );
    let password = FormField::new(PASSWORD_FIELD)
        .label("密码")
        .required(true)
        .help_text("至少 8 个字符；只在本机示例中使用")
        .child(
            TextInput::new(PASSWORD_INPUT)
                .password(true)
                .placeholder("输入密码")
                .flex_item(FlexItem::fill()),
        );

    let root = Flex::column("root")
        .padding(Edges::all(28.0))
        .gap(16.0)
        .push(Box::new(
            TextLabel::new("form.title", "创建账户").size(22.0),
        ))
        .push(Box::new(
            TextLabel::new(
                "form.description",
                "所有控件都是纯 Rust 自绘；点击标签也会把焦点交给输入框。",
            )
            .color(y901_ui::Color::rgba(0.65, 0.70, 0.78, 1.0)),
        ))
        .push(Box::new(name))
        .push(Box::new(email))
        .push(Box::new(password))
        .push(Box::new(
            Button::new("form.submit.button", "创建账户")
                .on_click(SUBMIT_CMD, Json::Null)
                .flex_item(FlexItem::height(38.0)),
        ))
        .push(Box::new(
            TextLabel::new(STATUS_ID, "填写完成后点击“创建账户”。")
                .color(y901_ui::Color::rgba(0.65, 0.70, 0.78, 1.0)),
        ));
    UiTree::new(Box::new(root))
}

fn main() -> Result<(), String> {
    create_runtime().run(
        Box::new(FormDemo {
            form: Form::new()
                .field(NAME_FIELD)
                .field(EMAIL_FIELD)
                .field(PASSWORD_FIELD),
            submits: 0,
        }),
        Box::new(build),
        Options::new("Y901 · 表单字段", 560, 620),
    )
}
