//! # Y901
//!
//! **纯 Rust 通用桌面 GUI 框架的单一入口**。默认依赖只包含通用 GUI：
//! 窗口、布局、控件、渲染与平台后端；终端能力是显式可选扩展。
//!
//! ```toml
//! [dependencies]
//! y901 = "0.15.0"
//! ```
//!
//! ```no_run
//! use y901::prelude::*;
//!
//! // 业务代码不需要任何 `#[cfg(target_os)]`：平台分叉在 y901 内部完成。
//! let runtime = y901::create_runtime();
//! let _ = runtime; // 真正启动需要窗口环境（见 README 的 hello 示例）
//! ```
//!
//! ## 结构
//!
//! 子 crate 都是**实现细节**，这里统一 re-export；需要更细的依赖控制时才直接用它们：
//!
//! | 模块 | 子 crate | 职责 |
//! |---|---|---|
//! | [`core`] | `y901-core` | 区间布局与 Unicode 显示宽度等纯数据原语 |
//! | [`ui`] | `y901-ui` | 控件树、布局、事件、主题、渲染契约 |
//! | [`render`] | `y901-render` | 字体引擎、软光栅器、图集、mip |
//! | [`widgets`] | `y901-widgets` | 通用基础控件（按钮/文本/输入/滚动/布局容器） |
//! | `terminal`（可选） | `y901-extras` | TerminalWidget / Grid / VT / PTY；启用 `terminal` / `extras` feature 才存在 |
//! | [`runtime`] | `y901-runtime` | 平台无关事件循环与 `Host`/`PlatformRuntime` 契约 |
//! | [`shell`] | `y901-shell` | `create_runtime()`、剪贴板、文件对话框、系统通知、密钥、快照 |
//! | [`backend`] | Windows / X11 / Web | 当前目标的平台后端（`cfg` 选择） |
//!
//! ## 加新模块的规矩
//!
//! 新能力**先**进对应的子 crate，**再**在这里 re-export 一次 —— 这样"一个入口"不会
//! 随时间退化成"入口只覆盖一半"。`prelude` 只放**启动应用必用**的类型，
//! 不要把每个控件都塞进去（用户 `use y901::widgets::*` 即可）。
//!
//! ## 为什么不是"一个大 crate"
//!
//! - **编译期**：改一个控件不必重编渲染器与平台后端；
//! - **依赖裁剪**：只想用布局原语的人不必拉 D3D11 / X11 协议栈；
//! - **平台条件依赖**：`backend` 只在对应目标平台参与编译（wasm 用 `cdylib` 导出，
//!   桌面完全不编译浏览器绑定）。
//!
//! 代价是安装时依赖树里会看到若干 `y901-*` —— 但它们都是同一个 workspace 的
//! **同版本** crate，不引入任何第三方 C/C++ 依赖。

#![deny(missing_docs)]

/// **无障碍桥**：语义树 → AccessKit（Windows UIA / Linux AT-SPI 的共同底座）。
///
/// 只有启用 `a11y` feature 时才存在：它会把 accesskit 拉进依赖树。
#[cfg(feature = "a11y")]
pub use y901_a11y as a11y;
/// 区间布局与 Unicode 显示宽度等**纯数据**原语。
pub use y901_core as core;
/// 可选终端扩展：Grid / VT / PTY / `TerminalWidget`。
///
/// 默认不存在。终端应用要么直接依赖 `y901-extras`，要么启用本 crate 的
/// `terminal`（或兼容别名 `extras`）feature：
///
/// ```toml
/// y901 = { version = "0.15.0", features = ["terminal"] }
/// ```
#[cfg(feature = "terminal")]
pub use y901_extras as terminal;
/// 旧模块名的兼容别名；与 [`terminal`] 指向同一个扩展 crate。
#[cfg(feature = "terminal")]
pub use y901_extras as extras;
/// 字体引擎、软光栅器、图集与 mip。
pub use y901_render as render;
/// 平台无关的事件循环骨架与 `Host` / `PlatformRuntime` 契约。
pub use y901_runtime as runtime;
/// 应用壳：`create_runtime()`、剪贴板、文件对话框、系统通知、密钥、快照。
pub use y901_shell as shell;
/// 跨平台文件与目录选择对话框（当前 Windows 有原生实现）。
///
/// ```no_run
/// let selected = y901::file_dialog::FileDialog::open_file()
///     .filter(y901::file_dialog::FileFilter::new("Text", ["*.txt"]))
///     .show()?;
/// # Ok::<(), y901::file_dialog::FileDialogError>(())
/// ```
pub use y901_shell::file_dialog;
/// 跨平台系统通知（当前 Windows 使用 WinRT Toast）。
///
/// 未打包的 Windows 桌面应用通常需要通过 [`notification::Notification::app_id`]
/// 提供已注册的 AppUserModelID；Linux/X11 与 Web 返回
/// [`notification::NotificationError::Unsupported`]。
///
/// ```no_run
/// let result = y901::notification::Notification::new("构建完成")
///     .body("3 个警告")
///     .show();
/// # let _ = result;
/// ```
pub use y901_shell::notification;
/// 控件树、布局、事件、主题与渲染契约。
pub use y901_ui as ui;
/// 通用基础控件。
pub use y901_widgets as widgets;

// 模块自带 `//!` 文档；不要额外加 `///`，否则 intra-doc 链接会按 crate 根作用域解析。
pub mod app;

/// 当前目标平台的**具体后端实现**（浏览器 / wasm32）。
#[cfg(target_arch = "wasm32")]
pub use y901_backend_web as backend;
/// 当前目标平台的**具体后端实现**。
///
/// 业务代码通常**不需要**它（用 [`create_runtime`] 即可）；需要触碰后端细节
/// （例如查询 X11 的 DPI 缩放）时才用。
#[cfg(target_os = "windows")]
pub use y901_backend_win32 as backend;
/// 当前目标平台的**具体后端实现**（X11）。
#[cfg(target_os = "linux")]
pub use y901_backend_x11 as backend;

/// 创建**当前平台**的运行时。
///
/// 这是启动一个 Y901 应用的唯一入口：返回的 `Box<dyn PlatformRuntime>` 只需要
/// `.run(host, build, options)`，业务代码不出现任何平台 `cfg`。
///
/// 未实现的平台、以及浏览器入口的初始化失败都不会 panic；错误会在已有的
/// `.run(...)` / `.run_session(...)` 返回。需要在创建阶段立即处理错误时用
/// [`try_create_runtime`]。
pub use y901_shell::create_runtime;

/// 查询当前平台的系统主题偏好（深色 / 高对比度）。
///
/// 本函数返回一次性快照；需要持续跟随系统变化时，使用
/// [`runtime::Options::theme_mode`] 选择 `ThemeMode::System`（Win32/X11/Web，仅内置主题）。
/// 与 [`ui::theme::Theme::resolve`] 组合即可得到具体主题；探测规则见
/// `y901_shell::system_theme` 的文档。
pub use y901_shell::system_theme;

/// 尝试创建**当前平台**的运行时，并在创建阶段返回初始化错误。
///
/// 该入口不改变 [`create_runtime`] 的历史签名；原生平台当前返回 `Ok`，
/// wasm 的 canvas 查找、槽位预留和 runtime 登记错误会直接返回 `Err`。
pub use y901_shell::try_create_runtime;

/// 浏览器多实例入口：把指定 canvas 挂成独立 runtime。
///
/// 仅 wasm32 可用。桌面多窗口仍用 [`PlatformRuntime::run_many`]。
#[cfg(target_arch = "wasm32")]
pub use y901_shell::create_runtime_on;

/// 启动应用与画界面**必用**的类型。
///
/// 只放"每个应用都会用到"的东西；控件请 `use y901::widgets::*`，
/// 特殊能力请直接用对应模块。**不要**把它扩成"全量 re-export"——
/// 那会让 glob 导入变得不可预测。
///
/// 注意这里**逐个列**控件，而不是 `pub use crate::widgets::prelude::*`：
/// 已发布的 `y901-widgets 0.2.5` 里没有 `prelude` 模块（那是本版新加的），
/// 而 `cargo publish` 的校验构建是**对着 registry 里已发布的依赖**编的 ——
/// 引用它会让 `y901` 自己发不出去（实测报 `unresolved import crates::widgets::prelude`）。
/// 逐项列只用各版本都有的根 re-export，更稳。
pub mod prelude {
    pub use crate::runtime::{
        Host, Options, PlatformRuntime, WindowAttributes, WindowPosition, WindowSize,
    };
    pub use crate::ui::{
        CancelToken, Color, Constraints, Pos, Rect, Size, TextStyle, Timer, UiEvent, UiTask,
        UiTree, Widget,
    };
    pub use crate::widgets::{
        Accordion, AccordionMode, AccordionSection, Badge, Button, Checkbox, ComboBox,
        CommandPalette, Date, DatePicker, DatePickerText, DockLayout, DockSide, DockState, Form,
        FormField, Image, ProgressBar, RadioGroup, ScrollView, SearchField, Slider, Spinner,
        StatusBar, StatusBarItem, StatusBarSide, Switch, Table, Tabs, TextArea, TextInput,
        TextLabel, Toast, ToastAction, ToastKind, ToastQueue, Tooltip, VerticalList,
    };
}

#[cfg(test)]
mod tests {
    /// **入口契约**：`create_runtime()` 必须可直接调用（构造 runtime 不需要窗口），
    /// 且返回的 trait object 能在未 `run` 的情况下安全析构。
    #[test]
    fn single_entry_creates_a_runtime() {
        let rt = crate::create_runtime();
        drop(rt); // 析构不得 panic（真正的窗口在 run 里才创建）
    }

    /// **prelude 可用性**：`use y901::prelude::*` 之后，常用类型与控件名不冲突、
    /// 且确实是同一个类型（这里抽查 `Size` 与 `UiTree`）。
    #[test]
    fn prelude_reexports_the_real_types() {
        use crate::prelude::*;
        let s = Size::new(3.0, 4.0);
        assert_eq!((s.w, s.h), (3.0, 4.0));
        // 只验证类型身份：`UiTree` 来自 y901-ui（`y901::ui::UiTree`）。
        fn takes_ui_tree(_t: &UiTree) {}
        let _ = takes_ui_tree;
        // 表单组合控件也必须能从门面 prelude 直接使用。
        let _ = FormField::new("prelude.form").child(TextInput::new("prelude.form.input"));
        let mut form = Form::new().field("prelude.form");
        assert!(form
            .validate(|v| v.required("prelude.form", "", ""))
            .is_valid());
        // M3 产品组件也必须能从门面 prelude 直接使用。
        let _ = CommandPalette::new("prelude.palette");
        let _ = DatePicker::new("prelude.date")
            .value(Date::new(2026, 12, 8))
            .text(DatePickerText::default());
        let _ = Table::new("prelude.table").column(y901_widgets::TableColumn::flex("名称"));
        let _ = ToastQueue::new("prelude.toasts");
        let _ = StatusBar::new("prelude.status")
            .left(StatusBarItem::new("就绪"))
            .right("UTF-8");
        let _ = Accordion::new(
            "prelude.accordion",
            vec![AccordionSection::with_content("帮助", "键盘与焦点")],
        )
        .mode(AccordionMode::Multiple);
        let dock = DockLayout::new(
            "prelude.dock",
            Box::new(TextLabel::new("prelude.dock.center", "编辑器")),
        )
        .left(
            Box::new(TextLabel::new("prelude.dock.left", "资源管理器")),
            220.0,
        )
        .bottom(
            Box::new(TextLabel::new("prelude.dock.bottom", "终端")),
            140.0,
        );
        let state = DockState::new(220.0, 280.0, 140.0);
        assert_eq!(state.width(DockSide::Left), 220.0);
        assert!(dock.has_left() && dock.has_bottom());
    }

    /// **模块别名必须指向同一个 crate**：`y901::ui` 与 `y901_ui` 是同一套类型。
    #[test]
    fn module_aliases_point_at_the_same_crates() {
        let a: crate::ui::Size = crate::ui::Size::new(1.0, 2.0);
        let b: y901_ui::Size = a;
        assert_eq!(b.w, 1.0);
    }

    /// 文件对话框必须能从唯一门面直接命名，而不是只能走 `y901_shell`。
    #[test]
    fn facade_file_dialog_reexport_is_usable() {
        let dialog = crate::file_dialog::FileDialog::open_file()
            .filter(crate::file_dialog::FileFilter::new("Text", ["*.txt"]));
        assert_eq!(dialog.kind(), crate::file_dialog::FileDialogKind::OpenFile);
        assert_eq!(
            crate::file_dialog::FileDialog::is_supported(),
            cfg!(target_os = "windows")
        );
    }

    /// 系统通知入口必须能从唯一门面直接命名，而不是只能走 `y901_shell`。
    #[test]
    fn facade_notification_reexport_is_usable() {
        let notification = crate::notification::Notification::new("构建完成").body("3 个警告");
        assert_eq!(notification.clone(), notification);
        assert_eq!(
            crate::notification::Notification::is_supported(),
            cfg!(target_os = "windows")
        );
    }

    /// **门面必须能真正启用 shaping**：只给 `y901-render` 加 feature
    /// 不够，用户通过 `y901 = { features = ["shaping"] }` 时必须能从
    /// `y901::render` 直接拿到 shaped 布局入口。
    #[cfg(feature = "shaping")]
    #[test]
    fn facade_shaping_feature_exposes_shape_text() {
        let font = crate::test_fonts::latin();
        let layout = crate::render::text::shape_text(
            "abc مرحبا",
            16.0,
            |_| Some(0),
            |face| (face == 0).then_some(font.as_slice()),
        )
        .expect("shaping should succeed");
        assert!(layout.width > 0.0);
        assert_eq!(layout.carets.first().map(|caret| caret.byte), Some(0));
        assert_eq!(
            layout.carets.last().map(|caret| caret.byte),
            Some("abc مرحبا".len())
        );
    }

    /// 发布身份与默认依赖图必须保持通用 GUI：终端只是显式扩展，不能在
    /// 关键词、默认依赖或旧 `extras` 名称里回流。
    #[test]
    fn default_facade_is_not_a_terminal_framework() {
        let manifest = include_str!("../Cargo.toml");
        let keywords = manifest
            .lines()
            .find(|line| line.trim_start().starts_with("keywords"))
            .expect("Cargo.toml should declare keywords");
        assert!(
            !keywords.contains("\"terminal\""),
            "terminal must not be a facade keyword: {keywords}"
        );
        assert!(manifest.contains("y901-extras"));
        assert!(!manifest.contains("portable-pty"));
        assert!(manifest.contains("default = []"));
        assert!(manifest.contains("optional = true"));
    }

    /// 通用 crate 不得依赖终端扩展或 PTY；只有 `y901` 门面的可选
    /// `terminal` feature 可以引用 `y901-extras`。
    #[test]
    fn general_crates_stay_terminal_free() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        for name in [
            "y901-core",
            "y901-ui",
            "y901-widgets",
            "y901-render",
            "y901-runtime",
            "y901-a11y",
            "y901-backend-win32",
            "y901-backend-x11",
            "y901-backend-web",
            "y901-shell",
        ] {
            let manifest = std::fs::read_to_string(root.join("../").join(name).join("Cargo.toml"))
                .unwrap_or_else(|e| panic!("read {name}/Cargo.toml: {e}"));
            for forbidden in ["y901-extras", "portable-pty", "crossbeam-channel"] {
                assert!(
                    !manifest.contains(forbidden),
                    "{name} must not depend on {forbidden}:\n{manifest}"
                );
            }
        }
    }

    /// 终端扩展只能通过 `terminal` feature 显式启用。
    #[cfg(feature = "terminal")]
    #[test]
    fn terminal_extension_is_opt_in() {
        let terminal = crate::terminal::TerminalWidget::new("t", 80, 24);
        assert_eq!(terminal.grid().cols, 80);
        assert_eq!(terminal.grid().rows, 24);
        let legacy = crate::extras::TerminalWidget::new("legacy", 1, 1);
        assert_eq!(legacy.grid().cols, 1);
    }
}
#[cfg(test)]
mod test_fonts;
