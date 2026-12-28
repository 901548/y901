//! # y901-widgets
//!
//! 官方**通用**组件库。约定：
//!
//! 1. 每个组件只实现 `y901_ui::Widget`，不知道后端是 D3D11 还是别的；
//! 2. 组件之间**互不认识**——不引用对方的 id，也不调用对方的方法；
//! 3. 需要联动时，组件只发 `Command`，由应用层解释语义；
//! 4. **不依赖任何具体子系统**（PTY、网络、文件系统…）。
//!    需要那些的组件住在可选的 `y901-extras` 扩展。
//!
//! 目前提供：
//! - [`Button`]：点击只发命令
//! - [`TextLabel`]：只显示文字
//! - [`TextInput`]：单行输入（含 IME / 选区 / 剪贴板抽象）
//! - [`Form`]/[`FormField`]：表单聚合校验与字段包装
//! - [`DatePicker`]：公历日期弹层选择与最小/最大边界
//! - [`Table`]：数据表格（排序、过滤、多选、列宽拖拽与可编辑单元格）
//! - [`ScrollView`]：滚动容器（局部重绘友好）
//! - [`ListView`]：通用虚拟列表（行内容由回调提供）
//! - [`CommandPalette`]：键盘优先的应用命令检索与执行覆盖层
//! - [`ToastQueue`]：带超时、动作与 live region 语义的通知队列
//! - [`StyledText`]：富文本（段落 + 代码块）
//! - [`DockLayout`]：左/中/右/底四区停靠容器（可拖拽分隔条）
//! - [`CodeEditor`]：多行代码编辑预设（无语法高亮/补全）
//! - [`RichTextEditor`]：[`Block`] 模型上的可编辑富文本（IME/视觉导航仍有限制）
//! - [`MarkdownViewer`]：受限 Markdown 子集展示
//! - [`LineChart`]/[`BarChart`]/[`ChartSeries`]：轻量语义图表
//! - [`FileExplorer`]/[`FileEntry`]：纯内存文件树浏览（不做文件 I/O）
//! - [`Flex`]/[`Stack`]：布局（在 `y901_ui` 里）
//! - [`Menu`]/[`Dialog`]：浮层内容（挂载交 `UiTree::popups`）
//!
//! [`Flex`]: y901_ui::Flex
//! [`Stack`]: y901_ui::Stack

#![deny(missing_docs)]
pub mod accordion;
pub mod alert;
pub mod badge;
pub mod button;
pub mod chart;
pub mod checkbox;
mod clipboard;
pub mod code_editor;
pub mod combo_box;
pub mod command_palette;
pub mod context_menu;
pub mod date_picker;
pub mod dock;
pub mod empty_state;
pub mod error_state;
pub mod file_explorer;
pub mod form;
pub mod form_field;
pub mod image;
pub mod label;
pub mod list;
pub mod list_view;
pub mod markdown_viewer;
pub mod menu_bar;
pub mod number_input;
pub mod overlay;
pub mod popover;
pub mod progress;
pub mod radio;
pub mod rich_text;
pub mod rich_text_editor;
pub mod scroll;
pub mod skeleton;
pub mod slider;
pub mod spinner;
pub mod split;
mod state_layout;
pub mod status_bar;
pub mod style;
pub mod switch;
pub mod table;
pub mod tabs;
#[cfg(test)]
mod test_fonts;
pub mod text_area;
pub mod text_input;
pub mod toast;
pub mod tooltip;
pub mod tree_view;
mod triangle;
#[cfg(test)]
mod typography_test_support;

#[cfg(test)]
mod a11y_tests;

pub use accordion::{Accordion, AccordionMode, AccordionSection};
pub use badge::{Badge, BadgeKind};
pub use button::Button;
pub use chart::{BarChart, ChartSeries, LineChart};
pub use checkbox::Checkbox;
pub use clipboard::{Clipboard, MemoryClipboard, NullClipboard};
pub use code_editor::CodeEditor;
pub use combo_box::{ComboBox, Select};
pub use command_palette::{CommandPalette, PaletteCommand};
pub use context_menu::ContextMenu;
pub use date_picker::{Date, DatePicker, DatePickerText};
pub use dock::{DockLayout, DockSide, DockState};
pub use file_explorer::{FileEntry, FileEntryKind, FileExplorer};
pub use image::Image;
pub use label::{parse_color, TextLabel};
pub use list::VerticalList;
pub use list_view::{ListView, RowPainter, VirtualList, VirtualizedList};
pub use markdown_viewer::{parse_markdown, MarkdownViewer};
pub use overlay::{Dialog, Menu};
pub use popover::Popover;
pub use progress::ProgressBar;
pub use radio::RadioGroup;
pub use rich_text::{Block, InlineStyle, RichText, Span, StyledText};
pub use rich_text_editor::{RichTextEditor, RichTextPosition};
pub use scroll::{ScrollView, Scrollbar};
pub use skeleton::{Skeleton, SkeletonShape};
pub use slider::Slider;
pub use split::SplitView;
pub use status_bar::{StatusBar, StatusBarItem, StatusBarSide};
pub use style::WidgetStyle;
pub use tabs::Tabs;
pub use text_area::TextArea;
pub use text_input::TextInput;
pub use tooltip::{Tooltip, TooltipHost};
pub use tree_view::{TreeItem, TreeView};

/// 把一条命令的 `args` 替换成新的（`Command` 本身没有 `with_args`，只能重建）。
///
/// 为什么在组件层而不是 `y901-ui`：这只是"带上本次事件的参数"的便利函数，
/// 属于组件约定而非框架能力；框架侧保持 `Command` 的极简定义。
pub(crate) fn command_with_args(
    cmd: &y901_ui::Command,
    args: y901_ui::json::Json,
) -> y901_ui::Command {
    use y901_ui::Command;
    match cmd {
        Command::App { name, .. } => Command::app(name.clone(), args),
        Command::Node { target, action, .. } => Command::node(target.clone(), action.clone(), args),
    }
}

/// 从动作参数里取一个非负整数；缺失、非数值、NaN/Infinity 都回退到默认值。
pub(crate) fn action_arg_usize(args: &y901_ui::json::Json, key: &str, fallback: usize) -> usize {
    args.get(key)
        .and_then(|value| value.as_f64())
        .filter(|value| value.is_finite() && *value >= 0.0)
        .map(|value| value.min(usize::MAX as f64) as usize)
        .unwrap_or(fallback)
}

/// 从动作参数里取一个严格有效的集合索引。
///
/// 与 [`action_arg_usize`] 不同，这里不接受小数、NaN、Infinity 或越界值：
/// 无障碍/调试动作要么精确命中一个元素，要么整条动作被忽略，不能靠 `as usize`
/// 静默截断到错误下标。
pub(crate) fn action_arg_integer(args: &y901_ui::json::Json, key: &str) -> Option<usize> {
    let value = args.get(key)?.as_f64()?;
    if !value.is_finite() || value < 0.0 || value.fract() != 0.0 || value > usize::MAX as f64 {
        return None;
    }
    Some(value as usize)
}

pub(crate) fn action_arg_index(args: &y901_ui::json::Json, len: usize) -> Option<usize> {
    action_arg_integer(args, "index").filter(|index| *index < len)
}

/// 从动作参数里取一个严格有限的数值并安全转换为 f32。
///
/// 缺失、非数值、NaN 与正负无穷返回 None；有限 f64 超出 f32 范围时夹到
/// f32 的有限边界，避免转换为无穷后污染滚动偏移或几何状态。
pub(crate) fn action_arg_finite_f32(args: &y901_ui::json::Json, key: &str) -> Option<f32> {
    let value = args.get(key)?.as_f64()?;
    if !value.is_finite() {
        return None;
    }
    Some(value.clamp(f32::MIN as f64, f32::MAX as f64) as f32)
}

/// 将布局/渲染度量中的 DPI scale 归一化为正有限值。
///
/// 非有限值与非正值不能进入几何乘法，否则会把控件矩形、命中范围与缓存键污染为
/// `NaN`/负尺寸。统一回退到 1.0，保持逻辑像素口径。
pub(crate) fn normalized_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

/// 单行控件还要拦住的强制断行：VT/FF 不属于 Bidi 段落分隔符，但排版引擎会把
/// 它们当作 mandatory break；若保留在 buffer 里，单行控件会被切成两行。
pub(crate) fn is_single_line_separator(ch: char) -> bool {
    y901_ui::is_paragraph_separator(ch) || matches!(ch, '\u{000B}' | '\u{000C}')
}

/// 单行控件唯一允许进入缓冲区的换行规范：每个段落/强制换行变成一个空格。
///
/// CRLF 是一个分隔符（只产生一个空格）；LF、CR、U+001C..=U+001E、U+0085、
/// U+2028、U+2029、VT、FF 也统一归一化，避免 Bidi 或强制断行把单行控件切成两行。
pub(crate) fn single_line_text(text: impl Into<String>) -> String {
    let text = text.into();
    if !text.chars().any(is_single_line_separator) {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if is_single_line_separator(ch) {
            if ch == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out
}

pub use alert::{Alert, AlertKind};
pub use empty_state::EmptyState;
pub use error_state::ErrorState;
pub use form::{Form, FormFieldError, FormReport, FormValidation};
pub use form_field::FormField;
pub use menu_bar::{MenuBar, MenuEntry};
pub use number_input::NumberInput;
pub use spinner::Spinner;
pub use switch::Switch;
pub use table::{
    CellEditState, DataGrid, SortOrder, Table, TableCellEdit, TableColumn, VirtualizedTable,
};
pub use text_input::SearchField;
pub use toast::{
    Toast, ToastAction, ToastId, ToastKind, ToastQueue, DEFAULT_MAX_QUEUE, DEFAULT_MAX_VISIBLE,
    DEFAULT_TIMEOUT,
};
/// 常用控件的 glob 导入入口：`use y901_widgets::prelude::*;`。
///
/// 为什么单独一个 prelude 而不是让用户 `use y901_widgets::*`：
/// 后者会把 `Block` / `Span` / `RowPainter` 这类**只在特定场景用**的类型
/// 也塞进作用域，容易与业务自己的同名类型撞车。这里只放"画界面几乎必用"的那批。
pub mod prelude {
    pub use crate::{
        Accordion, Badge, BarChart, Button, ChartSeries, Checkbox, CodeEditor, ComboBox,
        CommandPalette, DataGrid, Date, DatePicker, DockLayout, DockSide, DockState, FileEntry,
        FileExplorer, Form, FormField, Image, LineChart, ListView, MarkdownViewer, ProgressBar,
        RadioGroup, RichTextEditor, ScrollView, SearchField, Select, Slider, Spinner, StatusBar,
        Switch, Table, Tabs, TextInput, TextLabel, Toast, ToastAction, ToastKind, ToastQueue,
        Tooltip, VerticalList, VirtualList, VirtualizedList, VirtualizedTable,
    };
}

#[cfg(test)]
mod semantic_alias_tests {
    use super::*;
    use y901_ui::{Role, Widget};

    #[test]
    fn aliases_preserve_underlying_control_contracts() {
        let select = Select::new("select", vec!["A", "B"]).selected(Some(1));
        assert_eq!(select.id(), "select");
        assert_eq!(select.selected_index(), Some(1));
        assert_eq!(select.role(), y901_ui::Role::COMBOBOX);

        let search = SearchField::new("search").with_text("query");
        assert_eq!(search.id(), "search");
        assert_eq!(search.text(), "query");

        let list = VirtualizedList::new("virtual-list", 24.0);
        assert_eq!(list.id(), "virtual-list");
        assert_eq!(list.role(), Role::LIST);

        let table = VirtualizedTable::new("virtual-table");
        let grid: DataGrid = Table::new("grid");
        assert_eq!(table.id(), "virtual-table");
        assert_eq!(grid.id(), "grid");
        assert_eq!(table.role(), Role::TABLE);
        assert_eq!(grid.role(), Role::TABLE);
    }
}

#[cfg(test)]
mod lifecycle_contract_tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;
    use y901_ui::image::TextureId;
    use y901_ui::layout::LayoutCache;
    use y901_ui::{
        Axis, Color, Constraints, EventCtx, EventResult, Flex, Rect, RenderCtx, Size, TextMetrics,
        UiEvent, UiTree, Widget,
    };

    struct LifecycleProbe {
        id: &'static str,
        rect: Rect,
        unmounts: Rc<Cell<usize>>,
        releases: Rc<Cell<usize>>,
    }

    impl LifecycleProbe {
        fn new(id: &'static str, unmounts: Rc<Cell<usize>>, releases: Rc<Cell<usize>>) -> Self {
            Self {
                id,
                rect: Rect::ZERO,
                unmounts,
                releases,
            }
        }
    }

    impl Widget for LifecycleProbe {
        fn id(&self) -> &str {
            self.id
        }

        fn measure(
            &mut self,
            _m: &dyn TextMetrics,
            c: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            c.constrain(Size::new(80.0, 40.0))
        }

        fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn event(&mut self, _ctx: &mut EventCtx, _event: &UiEvent) -> EventResult {
            EventResult::Ignored
        }

        fn render(&mut self, ctx: &mut dyn RenderCtx) {
            ctx.fill_rect(self.rect, Color::WHITE);
        }

        fn release_textures(&mut self, out: &mut Vec<TextureId>) {
            self.releases.set(self.releases.get() + 1);
            out.push(TextureId(42));
        }

        fn on_unmount(&mut self) {
            self.unmounts.set(self.unmounts.get() + 1);
        }
    }

    fn counters() -> (Rc<Cell<usize>>, Rc<Cell<usize>>) {
        (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)))
    }

    #[test]
    fn scroll_view_child_unmounts_and_releases_once_on_tree_drop() {
        let (unmounts, releases) = counters();
        let scroll = ScrollView::new(
            "scroll",
            Box::new(LifecycleProbe::new(
                "child",
                Rc::clone(&unmounts),
                Rc::clone(&releases),
            )),
        );
        let tree = UiTree::new(Box::new(scroll));
        assert_eq!(unmounts.get(), 0);
        drop(tree);
        assert_eq!(unmounts.get(), 1, "ScrollView 子节点必须恰好卸载一次");
        assert_eq!(releases.get(), 1, "ScrollView 子节点必须恰好释放一次纹理");
    }

    #[test]
    fn scroll_view_child_unmounts_once_on_remove_node() {
        let (unmounts, releases) = counters();
        let root = Flex::row("root").push(Box::new(ScrollView::new(
            "scroll",
            Box::new(LifecycleProbe::new(
                "child",
                Rc::clone(&unmounts),
                Rc::clone(&releases),
            )),
        )));
        let mut tree = UiTree::new(Box::new(root));
        assert!(tree.remove_node("scroll"));
        assert_eq!(unmounts.get(), 1);
        assert_eq!(releases.get(), 1);
        assert!(!tree.remove_node("scroll"));
        assert_eq!(unmounts.get(), 1, "重复 remove_node 不得再次触发卸载");
        assert_eq!(releases.get(), 1);
    }

    #[test]
    fn split_view_children_unmount_once_when_popup_closes() {
        let (left_unmounts, left_releases) = counters();
        let (right_unmounts, right_releases) = counters();
        let mut tree = UiTree::new(Box::new(LifecycleProbe::new(
            "root",
            Rc::new(Cell::new(0)),
            Rc::new(Cell::new(0)),
        )));
        let split = SplitView::new(
            "split-popup",
            Axis::Horizontal,
            Box::new(LifecycleProbe::new(
                "left",
                Rc::clone(&left_unmounts),
                Rc::clone(&left_releases),
            )),
            Box::new(LifecycleProbe::new(
                "right",
                Rc::clone(&right_unmounts),
                Rc::clone(&right_releases),
            )),
        );
        assert!(tree.open_popup(Box::new(split), Rect::ZERO));
        assert_eq!(left_unmounts.get(), 0);
        assert!(tree.close_popup("split-popup"));
        assert_eq!(left_unmounts.get(), 1);
        assert_eq!(left_releases.get(), 1);
        assert_eq!(right_unmounts.get(), 1);
        assert_eq!(right_releases.get(), 1);
        drop(tree);
        assert_eq!(
            left_unmounts.get(),
            1,
            "关闭后的浮层不得在 Tree Drop 时重卸载"
        );
        assert_eq!(right_unmounts.get(), 1);
    }

    #[test]
    fn split_view_children_unmount_once_on_tree_drop_with_open_popup() {
        let (left_unmounts, left_releases) = counters();
        let (right_unmounts, right_releases) = counters();
        let mut tree = UiTree::new(Box::new(LifecycleProbe::new(
            "root",
            Rc::new(Cell::new(0)),
            Rc::new(Cell::new(0)),
        )));
        let split = SplitView::new(
            "split-open",
            Axis::Vertical,
            Box::new(LifecycleProbe::new(
                "top",
                Rc::clone(&left_unmounts),
                Rc::clone(&left_releases),
            )),
            Box::new(LifecycleProbe::new(
                "bottom",
                Rc::clone(&right_unmounts),
                Rc::clone(&right_releases),
            )),
        );
        assert!(tree.open_popup(Box::new(split), Rect::ZERO));
        drop(tree);
        assert_eq!(left_unmounts.get(), 1);
        assert_eq!(left_releases.get(), 1);
        assert_eq!(right_unmounts.get(), 1);
        assert_eq!(right_releases.get(), 1);
    }
}

#[cfg(test)]
mod contract_conformance_tests {
    use super::*;
    use y901_ui::Widget;

    /// P6.5 契约矩阵中的一条硬性不变量：`is_disabled()` 必须与
    /// `semantics().disabled` 一致，且交互控件必须暴露非空标签。
    fn assert_disabled_contract(widget: &dyn Widget) {
        let semantics = widget.semantics();
        assert!(semantics.exposed_to_ai, "{} 必须对外暴露语义", widget.id());
        assert_eq!(
            semantics.disabled,
            widget.is_disabled(),
            "{} 的 is_disabled 与语义 disabled 不一致",
            widget.id()
        );
        assert!(!widget.focusable(), "{} 禁用时不得声明可聚焦", widget.id());
        assert!(
            !semantics.label.trim().is_empty(),
            "{} 缺少可读标签",
            widget.id()
        );
        assert!(
            semantics.actions.is_empty(),
            "{} 禁用时不得暴露可执行语义动作：{:?}",
            widget.id(),
            semantics.actions
        );
    }

    #[test]
    fn basic_controls_report_disabled_state_through_one_contract() {
        assert_disabled_contract(&Button::new("cfg.button", "保存").disabled(true));
        assert_disabled_contract(&Checkbox::new("cfg.check", "启用", false).disabled(true));
        assert_disabled_contract(
            &Switch::new("cfg.switch", false)
                .label("模式")
                .disabled(true),
        );
        assert_disabled_contract(&Slider::new("cfg.slider", 0.5).label("音量").disabled(true));
        assert_disabled_contract(
            &NumberInput::new("cfg.number", 1.0)
                .label("数量")
                .disabled(true),
        );
        assert_disabled_contract(&TextInput::new("cfg.input").label("名称").disabled(true));
        assert_disabled_contract(&TextArea::new("cfg.area").label("备注").disabled(true));
        assert_disabled_contract(
            &ComboBox::new("cfg.combo", vec!["A", "B"])
                .label("选项")
                .disabled(true),
        );
        assert_disabled_contract(
            &TreeView::new("cfg.tree", vec![TreeItem::leaf("节点")])
                .label("文件树")
                .disabled(true),
        );
    }

    #[test]
    fn search_field_keeps_the_text_input_contract() {
        let field = SearchField::new("cfg.search").label("搜索");
        assert_eq!(field.role(), y901_ui::Role::SEARCH_INPUT);
        assert!(field.focusable());
        assert_eq!(field.semantics().label, "搜索");
        assert!(!field.is_disabled());
    }

    #[test]
    fn composite_controls_report_disabled_state_through_one_contract() {
        assert_disabled_contract(
            &RadioGroup::new("cfg.radio", vec!["甲".into(), "乙".into()], Some(0))
                .label("模式")
                .disabled(true),
        );
        assert_disabled_contract(
            &Tabs::new(
                "cfg.tabs",
                vec!["一".into(), "二".into()],
                Box::new(|_, _, _, _| {}),
            )
            .label("页签")
            .disabled(true),
        );
        assert_disabled_contract(&DatePicker::new("cfg.date").label("日期").disabled(true));
        assert_disabled_contract(&ListView::new("cfg.list", 24.0).label("列表").disabled(true));
        assert_disabled_contract(&Table::new("cfg.table").label("表格").disabled(true));
        assert_disabled_contract(
            &Accordion::new(
                "cfg.accordion",
                vec![AccordionSection::new("分组").content("内容")],
            )
            .label("设置")
            .disabled(true),
        );
        assert_disabled_contract(
            &SplitView::horizontal(
                "cfg.split",
                Box::new(Button::new("cfg.split.a", "左")),
                Box::new(Button::new("cfg.split.b", "右")),
            )
            .label("分栏")
            .disabled(true),
        );
        assert_disabled_contract(
            &DockLayout::new("cfg.dock", Box::new(Button::new("cfg.dock.center", "中心")))
                .label("停靠")
                .disabled(true),
        );
        assert_disabled_contract(
            &crate::alert::Alert::new("cfg.alert", crate::alert::AlertKind::Warning, "注意")
                .disabled(true),
        );
        assert_disabled_contract(
            &crate::empty_state::EmptyState::new("cfg.empty", "暂无数据").disabled(true),
        );
        assert_disabled_contract(
            &crate::error_state::ErrorState::new("cfg.error", "加载失败").disabled(true),
        );
        assert_disabled_contract(&CodeEditor::new("cfg.code").label("代码").disabled(true));
        assert_disabled_contract(&RichTextEditor::new("cfg.rich").label("正文").disabled(true));
        assert_disabled_contract(
            &ScrollView::new(
                "cfg.scroll",
                Box::new(Button::new("cfg.scroll.button", "内容")),
            )
            .label("滚动区")
            .disabled(true),
        );
        assert_disabled_contract(
            &FileExplorer::new("cfg.files", vec![FileEntry::file("main.rs")])
                .label("文件")
                .disabled(true),
        );
        assert_disabled_contract(
            &ContextMenu::new("cfg.context", vec!["复制".into()])
                .label("上下文菜单")
                .disabled(true),
        );
        assert_disabled_contract(
            &StatusBar::new("cfg.status")
                .label("状态栏")
                .left(StatusBarItem::new("就绪"))
                .disabled(true),
        );
        assert_disabled_contract(&LineChart::new("cfg.line").label("趋势").disabled(true));
        assert_disabled_contract(&BarChart::new("cfg.bar").label("销量").disabled(true));
    }

    #[test]
    fn popover_disabled_state_omits_open_action_without_inventing_a_label() {
        let popover = Popover::new(
            "cfg.popover",
            y901_ui::Rect::new(0.0, 0.0, 24.0, 24.0),
            || Box::new(Button::new("cfg.popover.button", "打开")),
        )
        .disabled(true);
        let semantics = popover.semantics();
        assert!(semantics.exposed_to_ai);
        assert!(semantics.disabled);
        assert!(!popover.focusable());
        assert!(semantics.actions.is_empty());
        assert!(
            semantics.label.is_empty(),
            "浮层锚点不应编造可读名称，由使用方内容自行提供语义"
        );
    }

    #[test]
    fn runtime_setters_are_reachable_through_tree_mutation_entry() {
        let mut alert_tree = y901_ui::UiTree::new(Box::new(crate::alert::Alert::new(
            "cfg.alert",
            crate::alert::AlertKind::Warning,
            "注意",
        )));
        assert!(alert_tree.with_node_mut("cfg.alert", &mut |widget| {
            let alert = widget
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<crate::alert::Alert>())
                .expect("Alert downcast");
            assert!(alert.set_disabled(true));
        }));

        let mut empty_tree = y901_ui::UiTree::new(Box::new(crate::empty_state::EmptyState::new(
            "cfg.empty",
            "暂无数据",
        )));
        assert!(empty_tree.with_node_mut("cfg.empty", &mut |widget| {
            let state = widget
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<crate::empty_state::EmptyState>())
                .expect("EmptyState downcast");
            assert!(state.set_disabled(true));
        }));

        let mut error_tree = y901_ui::UiTree::new(Box::new(crate::error_state::ErrorState::new(
            "cfg.error",
            "加载失败",
        )));
        assert!(error_tree.with_node_mut("cfg.error", &mut |widget| {
            let state = widget
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<crate::error_state::ErrorState>())
                .expect("ErrorState downcast");
            assert!(state.set_disabled(true));
        }));

        let mut popover_tree = y901_ui::UiTree::new(Box::new(Popover::new(
            "cfg.popover",
            y901_ui::Rect::new(0.0, 0.0, 24.0, 24.0),
            || Box::new(Button::new("cfg.popover.button", "打开")),
        )));
        assert!(popover_tree.with_node_mut("cfg.popover", &mut |widget| {
            let popover = widget
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<Popover>())
                .expect("Popover downcast");
            assert!(popover.set_disabled(true));
        }));

        let mut progress_tree =
            y901_ui::UiTree::new(Box::new(ProgressBar::new("cfg.progress", 0.2)));
        assert!(progress_tree.with_node_mut("cfg.progress", &mut |widget| {
            let progress = widget
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<ProgressBar>())
                .expect("ProgressBar downcast");
            progress.set_value(0.75);
        }));

        let mut slider_tree = y901_ui::UiTree::new(Box::new(Slider::new("cfg.slider", 0.5)));
        assert!(slider_tree.with_node_mut("cfg.slider", &mut |widget| {
            let slider = widget
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<Slider>())
                .expect("Slider downcast");
            slider.set_value(0.8);
        }));

        let mut split_tree = y901_ui::UiTree::new(Box::new(SplitView::horizontal(
            "cfg.split",
            Box::new(Button::new("cfg.split.a", "左")),
            Box::new(Button::new("cfg.split.b", "右")),
        )));
        assert!(split_tree.with_node_mut("cfg.split", &mut |widget| {
            let split = widget
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<SplitView>())
                .expect("SplitView downcast");
            assert!(split.set_disabled(true));
        }));
    }

    #[test]
    fn informational_and_overlay_controls_expose_readable_labels() {
        let progress = ProgressBar::new("cfg.progress", 0.5).label("下载进度");
        let semantics = progress.semantics();
        assert!(semantics.exposed_to_ai);
        assert_eq!(semantics.label, "下载进度");
        assert!(!progress.is_disabled());

        let list = VerticalList::new("cfg.vertical").label("消息列表");
        let semantics = list.semantics();
        assert!(semantics.exposed_to_ai);
        assert_eq!(semantics.label, "消息列表");

        let mut palette = CommandPalette::new("cfg.palette")
            .label("命令查找")
            .placeholder("输入命令");
        palette.open();
        let semantics = palette.semantics();
        assert!(semantics.exposed_to_ai);
        assert_eq!(semantics.label, "命令查找");
        assert_eq!(semantics.modal, Some(true));
    }
}
