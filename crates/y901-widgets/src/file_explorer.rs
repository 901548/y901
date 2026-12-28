//! 文件树浏览控件。
//!
//! [`FileExplorer`] 只消费调用方提供的纯内存 [`FileEntry`] 树，不访问
//! `std::fs`，也不依赖任何平台文件系统或图标 API。应用负责把磁盘目录转换为
//! 模型，并通过 [`FileExplorer::activate_command`] 或 [`FileExplorer::on_open`]
//! 观察文件激活。
//!
//! ## 交互约定
//!
//! - 指针选择、方向键导航、展开/折叠与选中命令复用内部 [`TreeView`]；选择
//!   命令参数为 `{"path": [usize...]}`。
//! - `Enter` 或 `UiEvent::Action { name: "activate", args }` 激活当前项：
//!   有子项的目录通过 [`TreeView::toggle_expanded`] 展开/折叠；文件发出打开
//!   命令，参数为 `{"path": [usize...], "name": "<显示名>"}`。`args` 可带
//!   `"path"` 显式指定目标，并会先同步选中该路径；缺省则作用于当前选择。
//! - 初始所有带子项的分支按 [`TreeItem::branch`] 的约定展开；展开状态由内部
//!   [`TreeView`] 持有，模型保持不可变树结构。
//! - 禁用时拒绝交互与虚拟无障碍动作，不发出任何命令。
//! - 无障碍虚拟项复用 [`TreeView`] 的树项语义，并为可激活项补充 `activate`
//!   动作；该动作翻译到同一个激活入口。
//!
//! ## 边界
//!
//! 控件不执行文件 I/O、不监视磁盘、不排序或过滤，也不提供重命名、删除或系统
//! 图标。`FileEntry` 通过所有权保存，不能形成环；[`FileEntryKind::File`] 节点
//! 的子项在树转换和路径解析中会被忽略。直接修改 [`FileExplorer::inner_mut`] 会
//! 绕过命令与回调出口；调用方必须保持其节点顺序与 [`FileExplorer::entries`] 的
//! 路径索引一致。

use y901_ui::layout::LayoutCache;
use y901_ui::{
    Command, Constraints, Cursor, Edges, EventCtx, EventPhase, EventResult, FlexItem, Json, Key,
    MountCtx, NodeInfo, Pos, Rect, RenderCtx, Role, Semantics, Size, TextMetrics, TypographyStyle,
    UiEvent, Widget,
};

use crate::tree_view::{TreeItem, TreeView};

/// 文件树节点的语义类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileEntryKind {
    /// 普通文件；激活时发出打开命令。
    File,
    /// 目录；有子项时激活会展开或折叠。
    Directory,
}

/// 文件浏览器使用的纯内存条目。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    /// 显示名称，也是打开命令的 `name` 参数。
    pub name: String,
    /// 条目类型。
    pub kind: FileEntryKind,
    /// 子条目；仅 [`FileEntryKind::Directory`] 会采用这里的子项。
    pub children: Vec<FileEntry>,
}

impl FileEntry {
    /// 创建叶子文件（[`FileEntry::file`] 的别名）。
    pub fn leaf(name: impl Into<String>) -> Self {
        Self::file(name)
    }

    /// 创建普通文件条目（无子项）。
    pub fn file(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            kind: FileEntryKind::File,
            children: Vec::new(),
        }
    }

    /// 创建空目录条目。
    pub fn directory(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            kind: FileEntryKind::Directory,
            children: Vec::new(),
        }
    }

    /// 创建带子项的目录分支。
    pub fn branch(name: impl Into<String>, children: Vec<FileEntry>) -> Self {
        Self {
            name: name.into(),
            kind: FileEntryKind::Directory,
            children,
        }
    }

    /// 是否为普通文件。
    pub fn is_file(&self) -> bool {
        self.kind == FileEntryKind::File
    }

    /// 是否为目录。
    pub fn is_directory(&self) -> bool {
        self.kind == FileEntryKind::Directory
    }
}

type EntryCallback = Box<dyn FnMut(&FileEntry, &[usize])>;

enum ActionPath {
    Missing,
    Invalid,
    Path(Vec<usize>),
}

fn entry_at_in<'a>(entries: &'a [FileEntry], path: &[usize]) -> Option<&'a FileEntry> {
    let (first, rest) = path.split_first()?;
    let mut current = entries.get(*first)?;
    for &index in rest {
        if !current.is_directory() {
            return None;
        }
        current = current.children.get(index)?;
    }
    Some(current)
}

fn file_entry_to_tree_item(entry: &FileEntry) -> TreeItem {
    if entry.is_directory() && !entry.children.is_empty() {
        TreeItem::branch(
            entry.name.clone(),
            entry.children.iter().map(file_entry_to_tree_item).collect(),
        )
    } else {
        TreeItem::leaf(entry.name.clone())
    }
}

fn path_to_json(path: &[usize]) -> Json {
    Json::Arr(path.iter().map(|index| Json::from(*index)).collect())
}

fn parse_action_path(args: &Json) -> ActionPath {
    let Some(value) = args.get("path") else {
        return ActionPath::Missing;
    };
    let Json::Arr(items) = value else {
        return ActionPath::Invalid;
    };
    if items.is_empty() {
        return ActionPath::Invalid;
    }
    let mut path = Vec::with_capacity(items.len());
    for item in items {
        let Some(number) = item.as_f64() else {
            return ActionPath::Invalid;
        };
        if !number.is_finite()
            || number < 0.0
            || number.fract() != 0.0
            || number >= usize::MAX as f64
        {
            return ActionPath::Invalid;
        }
        path.push(number as usize);
    }
    ActionPath::Path(path)
}

/// 纯内存文件树浏览控件。
pub struct FileExplorer {
    entries: Vec<FileEntry>,
    inner: TreeView,
    activate_command: Command,
    on_select: Option<EntryCallback>,
    on_open: Option<EntryCallback>,
}

impl FileExplorer {
    /// 使用内存条目树创建文件浏览器。
    ///
    /// 带子项的目录会转换为默认展开的 [`TreeItem::branch`]；文件与空目录
    /// 转换为叶子项。默认文件激活命令为应用级 `"activate"`。
    pub fn new(id: impl Into<String>, roots: Vec<FileEntry>) -> Self {
        let tree_roots = roots.iter().map(file_entry_to_tree_item).collect();
        Self {
            entries: roots,
            inner: TreeView::new(id, tree_roots),
            activate_command: Command::app("activate", Json::obj()),
            on_select: None,
            on_open: None,
        }
    }

    /// [`FileExplorer::new`] 的语义化别名。
    pub fn from_entries(id: impl Into<String>, entries: Vec<FileEntry>) -> Self {
        Self::new(id, entries)
    }

    /// 设置无障碍名称。
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.inner = self.inner.label(text);
        self
    }

    /// 设置完整 Typography 样式，并转发给内部 [`TreeView`]。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.inner = self.inner.typography(style);
        self
    }

    /// 设置内部 [`TreeView`] 在 Flex 容器中的尺寸约束。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.inner = self.inner.flex_item(item);
        self
    }

    /// 设置禁用状态（构建器）。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.inner = self.inner.disabled(disabled);
        self
    }

    /// 运行时切换禁用状态；返回状态是否发生变化。
    pub fn set_disabled(&mut self, disabled: bool) -> bool {
        self.inner.set_disabled(disabled)
    }

    /// 当前是否禁用。
    pub fn is_disabled(&self) -> bool {
        self.inner.is_disabled()
    }

    /// 设置选中项变化命令。
    ///
    /// 转发给内部 [`TreeView`]；用户选择变化时参数为 `{"path": [usize...]}`，
    /// 程序侧 [`FileExplorer::select_path`] 不发命令。
    pub fn select_command(mut self, command: Command) -> Self {
        self.inner = self.inner.select_command(command);
        self
    }

    /// 设置文件激活时发往应用层的命令。
    ///
    /// 文件激活时实际参数会替换为 `{"path": [usize...], "name": "<显示名>"}`；
    /// 未调用时默认发出应用级 `"activate"` 命令。
    pub fn activate_command(mut self, command: Command) -> Self {
        self.activate_command = command;
        self
    }

    /// 用户选择变化后的回调：`(条目, 路径)`。
    ///
    /// 指针、键盘与无障碍选择变化都会在当前事件处理中触发；程序侧
    /// [`FileExplorer::select_path`] 与构造初始状态不会触发。
    pub fn on_select(mut self, callback: impl FnMut(&FileEntry, &[usize]) + 'static) -> Self {
        self.on_select = Some(Box::new(callback));
        self
    }

    /// 文件被激活后的回调：`(条目, 路径)`。
    ///
    /// 目录展开/折叠、禁用状态与无效目标不会触发。
    pub fn on_open(mut self, callback: impl FnMut(&FileEntry, &[usize]) + 'static) -> Self {
        self.on_open = Some(Box::new(callback));
        self
    }

    /// 根条目模型（只读）。
    pub fn entries(&self) -> &[FileEntry] {
        &self.entries
    }

    /// 按从根开始的子索引路径解析条目。
    ///
    /// 空路径、越界索引、穿过文件节点或穿过叶子目录的路径返回 `None`。
    pub fn entry_at(&self, path: &[usize]) -> Option<&FileEntry> {
        entry_at_in(&self.entries, path)
    }

    /// 当前选中路径。
    ///
    /// 与 [`TreeView::selected`] 一致：折叠祖先不会清除对子项的选中路径，
    /// 但激活只作用于当前可见行。
    pub fn selected_path(&self) -> Option<&[usize]> {
        self.inner.selected().map(Vec::as_slice)
    }

    /// 当前选中路径对应的条目。
    pub fn selected_entry(&self) -> Option<&FileEntry> {
        entry_at_in(&self.entries, self.selected_path()?)
    }

    /// 程序侧选中一个当前可见路径。
    ///
    /// 与 [`TreeView::select_path`] 一致：不发选择命令，也不触发
    /// [`FileExplorer::on_select`]；模型与树都找不到该路径时保持原选择。
    pub fn select_path(&mut self, path: &[usize]) -> bool {
        if entry_at_in(&self.entries, path).is_none() {
            return false;
        }
        self.inner.select_path(path)
    }

    /// 只读访问内部 [`TreeView`]。
    pub fn inner(&self) -> &TreeView {
        &self.inner
    }

    /// 可变访问内部 [`TreeView`]。
    ///
    /// 直接调用内部事件或状态修改接口会绕过本控件的命令与回调出口；调用方
    /// 必须确保内部节点顺序仍与 [`FileExplorer::entries`] 的路径索引一致。
    pub fn inner_mut(&mut self) -> &mut TreeView {
        &mut self.inner
    }

    /// 取出内部 [`TreeView`]，丢弃内存条目模型。
    pub fn into_inner(self) -> TreeView {
        self.inner
    }

    fn visible_index_for_path(&self, path: &[usize]) -> Option<usize> {
        self.inner
            .visible_rows()
            .into_iter()
            .position(|(visible, _)| visible.as_slice() == path)
    }

    fn virtual_row_index(&self, target: &str) -> Option<usize> {
        target
            .strip_prefix(self.inner.id())?
            .strip_prefix("#i")?
            .parse()
            .ok()
    }

    fn notify_selection_if_changed(&mut self, previous: Option<&[usize]>) {
        let Some(path) = self.inner.selected().cloned() else {
            return;
        };
        if previous == Some(path.as_slice()) {
            return;
        }
        let Some(entry) = entry_at_in(&self.entries, &path) else {
            return;
        };
        if let Some(callback) = self.on_select.as_mut() {
            callback(entry, &path);
        }
    }

    fn activate_path(&mut self, ctx: &mut EventCtx, path: &[usize]) -> EventResult {
        if self.visible_index_for_path(path).is_none() {
            return EventResult::Ignored;
        }
        let Some(entry) = entry_at_in(&self.entries, path) else {
            return EventResult::Ignored;
        };
        let is_directory = entry.is_directory();
        let has_children = !entry.children.is_empty();
        let name = entry.name.clone();
        if is_directory {
            if !has_children {
                return EventResult::Handled;
            }
            return if self.inner.toggle_expanded(path) {
                EventResult::Relayout
            } else {
                EventResult::Ignored
            };
        }

        let args = Json::obj()
            .set("path", path_to_json(path))
            .set("name", name);
        let command = crate::command_with_args(&self.activate_command, args);
        ctx.emit_command(command);
        if let (Some(callback), Some(entry)) =
            (self.on_open.as_mut(), entry_at_in(&self.entries, path))
        {
            callback(entry, path);
        }
        EventResult::Redraw
    }

    fn activate_selected(&mut self, ctx: &mut EventCtx) -> EventResult {
        let Some(path) = self.inner.selected().cloned() else {
            return EventResult::Ignored;
        };
        self.activate_path(ctx, &path)
    }

    fn activate_from_action(&mut self, ctx: &mut EventCtx, args: &Json) -> EventResult {
        let target = match parse_action_path(args) {
            ActionPath::Missing => match self.inner.selected().cloned() {
                Some(path) => path,
                None => return EventResult::Ignored,
            },
            ActionPath::Invalid => return EventResult::Ignored,
            ActionPath::Path(path) => path,
        };
        let Some(index) = self.visible_index_for_path(&target) else {
            return EventResult::Ignored;
        };
        if entry_at_in(&self.entries, &target).is_none() {
            return EventResult::Ignored;
        }

        let previous = self.inner.selected().cloned();
        let mut result = EventResult::Ignored;
        if previous.as_deref() != Some(target.as_slice()) {
            let select = UiEvent::Action {
                name: "select_index".to_string(),
                args: Json::obj().set("index", index),
            };
            result = self.inner.event(ctx, &select);
            if self.inner.selected().map(Vec::as_slice) != Some(target.as_slice()) {
                return EventResult::Ignored;
            }
        }
        self.notify_selection_if_changed(previous.as_deref());
        result.max(self.activate_path(ctx, &target))
    }

    fn handle_event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if self.inner.is_disabled() || ctx.phase == EventPhase::Capture {
            return self.inner.event(ctx, event);
        }
        match event {
            UiEvent::KeyRepeat {
                key: Key::Enter, ..
            } => EventResult::Handled,
            UiEvent::Key {
                key: Key::Enter, ..
            } => self.activate_selected(ctx),
            UiEvent::Action { name, args } if name == "activate" => {
                self.activate_from_action(ctx, args)
            }
            _ => {
                let previous = self.inner.selected().cloned();
                let result = self.inner.event(ctx, event);
                self.notify_selection_if_changed(previous.as_deref());
                result
            }
        }
    }
}

impl Widget for FileExplorer {
    fn id(&self) -> &str {
        self.inner.id()
    }

    fn role(&self) -> Role {
        self.inner.role()
    }

    fn flex(&self) -> FlexItem {
        self.inner.flex()
    }

    fn visibility(&self) -> y901_ui::Visibility {
        self.inner.visibility()
    }

    fn focusable(&self) -> bool {
        self.inner.focusable()
    }

    fn is_disabled(&self) -> bool {
        self.inner.is_disabled()
    }

    fn on_mount(&mut self, ctx: &mut MountCtx) {
        self.inner.on_mount(ctx);
    }

    fn on_unmount(&mut self) {
        self.inner.on_unmount();
    }

    fn save_state(&self) -> Option<Box<dyn std::any::Any>> {
        self.inner.save_state()
    }

    fn restore_state(&mut self, state: Box<dyn std::any::Any>) {
        self.inner.restore_state(state);
    }

    fn pointer_capture_lost(&mut self) {
        self.inner.pointer_capture_lost();
    }

    fn release_textures(&mut self, out: &mut Vec<y901_ui::image::TextureId>) {
        self.inner.release_textures(out);
    }

    fn is_open(&self) -> bool {
        self.inner.is_open()
    }

    fn wants_tab(&self) -> bool {
        self.inner.wants_tab()
    }

    fn a11y_virtual_children(&self) -> Vec<NodeInfo> {
        let mut children = self.inner.a11y_virtual_children();
        if self.inner.is_disabled() {
            return children;
        }
        let visible = self.inner.visible_rows();
        for child in &mut children {
            if child.semantics.disabled {
                continue;
            }
            let Some(index) = self.virtual_row_index(&child.id) else {
                continue;
            };
            let Some((path, _)) = visible.get(index) else {
                continue;
            };
            let Some(entry) = entry_at_in(&self.entries, path) else {
                continue;
            };
            let activatable = entry.is_file() || !entry.children.is_empty();
            if activatable
                && !child
                    .semantics
                    .actions
                    .iter()
                    .any(|action| action.name == "activate")
            {
                child.semantics.actions.push(y901_ui::ActionSpec::new(
                    "activate",
                    y901_ui::InputKind::None,
                ));
            }
        }
        children
    }

    fn a11y_virtual_parent(&self, target: &str) -> Option<String> {
        self.inner.a11y_virtual_parent(target)
    }

    fn a11y_virtual_event(&self, target: &str, event: &UiEvent) -> Option<UiEvent> {
        if self.inner.is_disabled() {
            return None;
        }
        if matches!(event, UiEvent::Action { name, .. } if name == "activate") {
            let index = self.virtual_row_index(target)?;
            self.inner.a11y_virtual_parent(target)?;
            let visible = self.inner.visible_rows();
            let (path, _) = visible.get(index)?;
            let entry = entry_at_in(&self.entries, path)?;
            if !entry.is_file() && entry.children.is_empty() {
                return None;
            }
            return Some(UiEvent::Action {
                name: "activate".to_string(),
                args: Json::obj().set("path", path_to_json(path)),
            });
        }
        self.inner.a11y_virtual_event(target, event)
    }

    fn cache_key(&self) -> Option<u64> {
        self.inner.cache_key()
    }

    fn clip(&self) -> Option<Rect> {
        self.inner.clip()
    }

    fn cursor_at(&self, pos: Pos) -> Cursor {
        self.inner.cursor_at(pos)
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn layout_version(&self) -> u64 {
        self.inner.layout_version()
    }

    fn is_width_dependent_height(&self) -> bool {
        self.inner.is_width_dependent_height()
    }

    fn height_for_width(
        &mut self,
        metrics: &dyn TextMetrics,
        width: f32,
        cache: &mut LayoutCache,
    ) -> Option<f32> {
        self.inner.height_for_width(metrics, width, cache)
    }

    fn measure_intrinsic(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        cache: &mut LayoutCache,
    ) -> Size {
        self.inner.measure_intrinsic(metrics, constraints, cache)
    }

    fn min_content_size(&mut self, metrics: &dyn TextMetrics, cache: &mut LayoutCache) -> Size {
        self.inner.min_content_size(metrics, cache)
    }

    fn max_content_size(&mut self, metrics: &dyn TextMetrics, cache: &mut LayoutCache) -> Size {
        self.inner.max_content_size(metrics, cache)
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        cache: &mut LayoutCache,
    ) -> Size {
        self.inner.measure(metrics, constraints, cache)
    }

    fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
        self.inner.arrange(rect, metrics, cache);
    }

    fn rect(&self) -> Rect {
        self.inner.rect()
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        self.handle_event(ctx, event)
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        self.inner.render(ctx);
    }

    fn semantics(&self) -> Semantics {
        self.inner.semantics()
    }

    fn padding(&self) -> Edges {
        Widget::padding(&self.inner)
    }

    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        self.inner.ink_overflow(metrics)
    }

    fn always_paints(&self) -> bool {
        self.inner.always_paints()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use y901_ui::layout::LayoutCache;
    use y901_ui::TextStyle;

    struct Metrics;

    impl TextMetrics for Metrics {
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

    fn sample_entries() -> Vec<FileEntry> {
        vec![
            FileEntry::branch(
                "src",
                vec![
                    FileEntry::branch(
                        "ui",
                        vec![FileEntry::file("button.rs"), FileEntry::leaf("lib.rs")],
                    ),
                    FileEntry::directory("empty"),
                ],
            ),
            FileEntry::file("README.md"),
            FileEntry::directory("assets"),
        ]
    }

    fn arrange(explorer: &mut FileExplorer) -> Rect {
        let metrics = Metrics;
        let mut cache = LayoutCache::new();
        let size = explorer.measure(
            &metrics,
            Constraints::loose(Size::new(320.0, 400.0)),
            &mut cache,
        );
        let rect = Rect::new(0.0, 0.0, 320.0, size.h);
        explorer.arrange(rect, &metrics, &mut cache);
        rect
    }

    fn key_event(key: Key) -> UiEvent {
        UiEvent::Key {
            key,
            modifiers: y901_ui::Modifiers::default(),
        }
    }

    fn app_command_parts(command: &Command) -> (&str, &Json) {
        match command {
            Command::App { name, args } => (name.as_str(), args),
            other => panic!("expected app command, got {other:?}"),
        }
    }

    fn path_arg(args: &Json) -> Vec<usize> {
        let Some(Json::Arr(items)) = args.get("path") else {
            panic!("expected path array");
        };
        items
            .iter()
            .map(|item| item.as_f64().expect("numeric path item") as usize)
            .collect()
    }

    fn visible_paths(explorer: &FileExplorer) -> Vec<Vec<usize>> {
        explorer
            .inner()
            .visible_rows()
            .into_iter()
            .map(|(path, _)| path)
            .collect()
    }

    fn assert_selected_path(explorer: &FileExplorer, expected: &[usize]) {
        assert_eq!(explorer.selected_path(), Some(expected));
    }

    #[test]
    fn constructors_and_path_resolution_stay_within_directory_children() {
        assert_eq!(FileEntry::leaf("a"), FileEntry::file("a"));
        assert!(FileEntry::file("a").is_file());
        assert!(FileEntry::directory("empty").children.is_empty());
        let branch = FileEntry::branch("dir", vec![FileEntry::file("x")]);
        assert!(branch.is_directory());
        assert_eq!(branch.children.len(), 1);

        let mut malformed = FileEntry::file("not-a-directory");
        malformed.children.push(FileEntry::file("hidden"));
        let entries = vec![
            FileEntry::branch(
                "src",
                vec![FileEntry::branch("ui", vec![FileEntry::leaf("button.rs")])],
            ),
            malformed,
            FileEntry::directory("empty"),
        ];
        let explorer = FileExplorer::from_entries("explorer", entries);

        assert_eq!(
            explorer
                .entry_at(&[0, 0, 0])
                .map(|entry| entry.name.as_str()),
            Some("button.rs")
        );
        assert_eq!(
            explorer.entry_at(&[1]).map(|entry| entry.name.as_str()),
            Some("not-a-directory")
        );
        assert!(explorer.entry_at(&[]).is_none());
        assert!(explorer.entry_at(&[9]).is_none());
        assert!(explorer.entry_at(&[0, 0, 3]).is_none());
        assert!(explorer.entry_at(&[0, 1]).is_none());
        assert!(explorer.entry_at(&[1, 0]).is_none());
        assert!(explorer.entry_at(&[2, 0]).is_none());
        assert_eq!(explorer.entries().len(), 3);
        assert!(visible_paths(&explorer)
            .iter()
            .all(|path| path.as_slice() != [1usize, 0].as_slice()));
    }

    #[test]
    fn nested_entries_map_to_tree_paths_and_programmatic_selection() {
        let mut explorer = FileExplorer::from_entries("explorer", sample_entries());
        assert_eq!(
            visible_paths(&explorer),
            vec![
                vec![0],
                vec![0, 0],
                vec![0, 0, 0],
                vec![0, 0, 1],
                vec![0, 1],
                vec![1],
                vec![2],
            ]
        );
        arrange(&mut explorer);
        let labels: Vec<String> = explorer
            .a11y_virtual_children()
            .into_iter()
            .map(|node| node.semantics.label)
            .collect();
        assert_eq!(
            labels,
            vec![
                "src",
                "ui",
                "button.rs",
                "lib.rs",
                "empty",
                "README.md",
                "assets"
            ]
        );

        assert!(explorer.select_path(&[0, 0, 1]));
        assert_selected_path(&explorer, &[0, 0, 1]);
        assert_eq!(
            explorer.selected_entry().map(|entry| entry.name.as_str()),
            Some("lib.rs")
        );
        assert!(!explorer.select_path(&[0, 0, 9]));
        assert_selected_path(&explorer, &[0, 0, 1]);
        assert_eq!(explorer.inner().id(), "explorer");
        assert_eq!(explorer.id(), "explorer");
        assert_eq!(explorer.role(), Role::TREE);
    }

    #[test]
    fn enter_toggles_directory_expansion_without_open_command() {
        let opened = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&opened);
        let mut explorer = FileExplorer::new("explorer", sample_entries())
            .activate_command(Command::app("explorer:open", Json::Null))
            .on_open(move |entry, path| {
                sink.borrow_mut().push((entry.name.clone(), path.to_vec()))
            });
        arrange(&mut explorer);
        assert!(explorer.select_path(&[0, 0]));

        let mut ctx = EventCtx::new(None, Size::new(320.0, 400.0));
        assert_eq!(
            explorer.event(&mut ctx, &key_event(Key::Enter)),
            EventResult::Relayout
        );
        assert_selected_path(&explorer, &[0, 0]);
        assert_eq!(explorer.inner().visible_len(), 5);
        assert!(ctx.commands.is_empty());
        assert!(opened.borrow().is_empty());

        assert_eq!(
            explorer.event(&mut ctx, &key_event(Key::Enter)),
            EventResult::Relayout
        );
        assert_eq!(explorer.inner().visible_len(), 7);
        assert!(ctx.commands.is_empty());

        assert!(explorer.select_path(&[0, 1]));
        assert_eq!(
            explorer.event(&mut ctx, &key_event(Key::Enter)),
            EventResult::Handled
        );
        assert_eq!(explorer.inner().visible_len(), 7);
        assert!(ctx.commands.is_empty());
        assert!(opened.borrow().is_empty());
    }

    #[test]
    fn enter_on_file_emits_command_with_path_and_name() {
        let opened = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&opened);
        let mut explorer = FileExplorer::new("explorer", sample_entries())
            .activate_command(Command::app("explorer:open", Json::Null))
            .on_open(move |entry, path| {
                sink.borrow_mut().push((entry.name.clone(), path.to_vec()))
            });
        arrange(&mut explorer);
        assert!(explorer.select_path(&[0, 0, 0]));

        let mut ctx = EventCtx::new(None, Size::new(320.0, 400.0));
        assert_eq!(
            explorer.event(&mut ctx, &key_event(Key::Enter)),
            EventResult::Redraw
        );
        assert_eq!(ctx.commands.len(), 1);
        let (name, args) = app_command_parts(&ctx.commands[0]);
        assert_eq!(name, "explorer:open");
        assert_eq!(path_arg(args), vec![0, 0, 0]);
        assert_eq!(
            args.get("name").and_then(|value| value.as_str()),
            Some("button.rs")
        );
        assert_eq!(
            *opened.borrow(),
            vec![("button.rs".to_string(), vec![0, 0, 0])]
        );

        let mut repeat_ctx = EventCtx::new(None, Size::new(320.0, 400.0));
        assert_eq!(
            explorer.event(
                &mut repeat_ctx,
                &UiEvent::KeyRepeat {
                    key: Key::Enter,
                    modifiers: y901_ui::Modifiers::default(),
                }
            ),
            EventResult::Handled
        );
        assert!(repeat_ctx.commands.is_empty());
        assert_eq!(opened.borrow().len(), 1);

        let mut default = FileExplorer::new("default-explorer", sample_entries());
        arrange(&mut default);
        assert!(default.select_path(&[1]));
        let mut default_ctx = EventCtx::new(None, Size::new(320.0, 400.0));
        assert_eq!(
            default.event(&mut default_ctx, &key_event(Key::Enter)),
            EventResult::Redraw
        );
        let (name, args) = app_command_parts(&default_ctx.commands[0]);
        assert_eq!(name, "activate");
        assert_eq!(path_arg(args), vec![1]);
        assert_eq!(
            args.get("name").and_then(|value| value.as_str()),
            Some("README.md")
        );
    }

    #[test]
    fn activate_action_selects_target_and_routes_subtree_entries() {
        let selected = Rc::new(RefCell::new(Vec::new()));
        let opened = Rc::new(RefCell::new(Vec::new()));
        let select_sink = Rc::clone(&selected);
        let open_sink = Rc::clone(&opened);
        let mut explorer = FileExplorer::new("explorer", sample_entries())
            .select_command(Command::app("explorer:select", Json::Null))
            .activate_command(Command::app("explorer:open", Json::Null))
            .on_select(move |entry, path| {
                select_sink
                    .borrow_mut()
                    .push((entry.name.clone(), path.to_vec()))
            })
            .on_open(move |entry, path| {
                open_sink
                    .borrow_mut()
                    .push((entry.name.clone(), path.to_vec()))
            });
        arrange(&mut explorer);

        let mut ctx = EventCtx::new(None, Size::new(320.0, 400.0));
        let event = UiEvent::Action {
            name: "activate".to_string(),
            args: Json::obj().set("path", vec![0usize, 0, 1]),
        };
        assert_eq!(explorer.event(&mut ctx, &event), EventResult::Redraw);
        assert_selected_path(&explorer, &[0, 0, 1]);
        assert_eq!(
            explorer.selected_entry().map(|entry| entry.name.as_str()),
            Some("lib.rs")
        );
        assert_eq!(ctx.commands.len(), 2);
        let (select_name, select_args) = app_command_parts(&ctx.commands[0]);
        assert_eq!(select_name, "explorer:select");
        assert_eq!(path_arg(select_args), vec![0, 0, 1]);
        let (open_name, open_args) = app_command_parts(&ctx.commands[1]);
        assert_eq!(open_name, "explorer:open");
        assert_eq!(path_arg(open_args), vec![0, 0, 1]);
        assert_eq!(
            open_args.get("name").and_then(|value| value.as_str()),
            Some("lib.rs")
        );
        assert_eq!(
            *selected.borrow(),
            vec![("lib.rs".to_string(), vec![0, 0, 1])]
        );
        assert_eq!(
            *opened.borrow(),
            vec![("lib.rs".to_string(), vec![0, 0, 1])]
        );

        let mut second_ctx = EventCtx::new(None, Size::new(320.0, 400.0));
        assert_eq!(
            explorer.event(
                &mut second_ctx,
                &UiEvent::Action {
                    name: "activate".to_string(),
                    args: Json::Null,
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(second_ctx.commands.len(), 1);
        let (name, args) = app_command_parts(&second_ctx.commands[0]);
        assert_eq!(name, "explorer:open");
        assert_eq!(path_arg(args), vec![0, 0, 1]);
        assert_eq!(selected.borrow().len(), 1);
        assert_eq!(opened.borrow().len(), 2);
    }

    #[test]
    fn keyboard_navigation_syncs_selection_and_callbacks() {
        let selected = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&selected);
        let mut explorer = FileExplorer::new("explorer", sample_entries())
            .select_command(Command::app("explorer:select", Json::Null))
            .on_select(move |entry, path| {
                sink.borrow_mut().push((entry.name.clone(), path.to_vec()))
            });
        arrange(&mut explorer);
        assert!(explorer.select_path(&[1]));
        assert!(selected.borrow().is_empty());

        let mut ctx = EventCtx::new(None, Size::new(320.0, 400.0));
        assert_eq!(
            explorer.event(&mut ctx, &key_event(Key::Up)),
            EventResult::Redraw
        );
        assert_selected_path(&explorer, &[0, 1]);
        assert_eq!(ctx.commands.len(), 1);
        let (name, args) = app_command_parts(&ctx.commands[0]);
        assert_eq!(name, "explorer:select");
        assert_eq!(path_arg(args), vec![0, 1]);
        assert_eq!(*selected.borrow(), vec![("empty".to_string(), vec![0, 1])]);
    }

    #[test]
    fn activate_rejects_malformed_out_of_range_and_hidden_paths() {
        let opens = Rc::new(RefCell::new(0usize));
        let sink = Rc::clone(&opens);
        let mut explorer = FileExplorer::new("explorer", sample_entries())
            .on_open(move |_, _| *sink.borrow_mut() += 1);
        arrange(&mut explorer);
        let bad_args = [
            Json::obj().set("path", "0"),
            Json::obj().set("path", Json::Arr(Vec::new())),
            Json::obj().set("path", Json::Arr(vec![Json::from(0.5f64)])),
            Json::obj().set("path", Json::Arr(vec![Json::from(-1.0f64)])),
            Json::obj().set("path", Json::Arr(vec![Json::Num(f64::NAN)])),
            Json::obj().set("path", Json::Arr(vec![Json::Num(f64::INFINITY)])),
            Json::obj().set("path", vec![99usize]),
            Json::obj().set("path", vec![1usize, 0]),
            Json::obj().set("path", vec![0usize, 1, 0]),
            Json::obj().set("path", Json::Null),
        ];
        for args in bad_args {
            let mut ctx = EventCtx::new(None, Size::new(320.0, 400.0));
            let event = UiEvent::Action {
                name: "activate".to_string(),
                args,
            };
            assert_eq!(explorer.event(&mut ctx, &event), EventResult::Ignored);
            assert!(ctx.commands.is_empty());
            assert!(explorer.selected_path().is_none());
        }
        assert_eq!(*opens.borrow(), 0);

        assert!(explorer.select_path(&[0, 0, 0]));
        assert!(explorer.inner_mut().toggle_expanded(&[0]));
        let mut enter_ctx = EventCtx::new(None, Size::new(320.0, 400.0));
        assert_eq!(
            explorer.event(&mut enter_ctx, &key_event(Key::Enter)),
            EventResult::Ignored
        );
        assert!(enter_ctx.commands.is_empty());
        let mut action_ctx = EventCtx::new(None, Size::new(320.0, 400.0));
        let hidden = UiEvent::Action {
            name: "activate".to_string(),
            args: Json::obj().set("path", vec![0usize, 0, 0]),
        };
        assert_eq!(
            explorer.event(&mut action_ctx, &hidden),
            EventResult::Ignored
        );
        assert!(action_ctx.commands.is_empty());
        assert_eq!(*opens.borrow(), 0);
    }

    #[test]
    fn disabled_explorer_rejects_events_and_restores_cleanly() {
        let opens = Rc::new(RefCell::new(0usize));
        let sink = Rc::clone(&opens);
        let mut explorer = FileExplorer::new("explorer", sample_entries())
            .disabled(true)
            .on_open(move |_, _| *sink.borrow_mut() += 1);
        arrange(&mut explorer);
        assert!(explorer.is_disabled());
        assert!(explorer.semantics().disabled);
        assert!(!explorer.focusable());
        assert!(explorer.select_path(&[0, 0, 0]));
        let children = explorer.a11y_virtual_children();
        assert!(children.iter().all(|node| {
            !node
                .semantics
                .actions
                .iter()
                .any(|action| action.name == "activate")
        }));
        assert!(explorer
            .a11y_virtual_event(
                "explorer#i2",
                &UiEvent::Action {
                    name: "activate".to_string(),
                    args: Json::obj(),
                }
            )
            .is_none());

        let mut ctx = EventCtx::new(None, Size::new(320.0, 400.0));
        assert_eq!(
            explorer.event(&mut ctx, &key_event(Key::Enter)),
            EventResult::Ignored
        );
        assert_eq!(
            explorer.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "activate".to_string(),
                    args: Json::obj(),
                }
            ),
            EventResult::Ignored
        );
        assert_eq!(
            explorer.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(40.0, 10.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: y901_ui::Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert!(ctx.commands.is_empty());
        assert_selected_path(&explorer, &[0, 0, 0]);
        assert_eq!(*opens.borrow(), 0);
        assert_eq!(explorer.inner().visible_len(), 7);

        assert!(explorer.set_disabled(false));
        assert!(!explorer.set_disabled(false));
        let mut enabled_ctx = EventCtx::new(None, Size::new(320.0, 400.0));
        assert_eq!(
            explorer.event(&mut enabled_ctx, &key_event(Key::Enter)),
            EventResult::Redraw
        );
        assert_eq!(enabled_ctx.commands.len(), 1);
        assert_eq!(*opens.borrow(), 1);
        assert!(explorer.set_disabled(true));
    }

    #[test]
    fn virtual_accessibility_exposes_and_routes_the_same_activate_entry() {
        let selected = Rc::new(RefCell::new(Vec::new()));
        let opened = Rc::new(RefCell::new(Vec::new()));
        let select_sink = Rc::clone(&selected);
        let open_sink = Rc::clone(&opened);
        let mut explorer = FileExplorer::new("explorer", sample_entries())
            .select_command(Command::app("explorer:select", Json::Null))
            .activate_command(Command::app("explorer:open", Json::Null))
            .on_select(move |entry, path| {
                select_sink
                    .borrow_mut()
                    .push((entry.name.clone(), path.to_vec()))
            })
            .on_open(move |entry, path| {
                open_sink
                    .borrow_mut()
                    .push((entry.name.clone(), path.to_vec()))
            });
        arrange(&mut explorer);

        let children = explorer.a11y_virtual_children();
        let file_node = children
            .iter()
            .find(|node| node.id == "explorer#i2")
            .expect("file row");
        assert_eq!(file_node.semantics.label, "button.rs");
        assert!(file_node
            .semantics
            .actions
            .iter()
            .any(|action| action.name == "click"));
        assert!(file_node
            .semantics
            .actions
            .iter()
            .any(|action| action.name == "activate"));
        let empty_dir = children
            .iter()
            .find(|node| node.id == "explorer#i4")
            .expect("empty directory row");
        assert!(empty_dir
            .semantics
            .actions
            .iter()
            .all(|action| action.name != "activate"));
        assert_eq!(
            explorer.a11y_virtual_parent("explorer#i2").as_deref(),
            Some("explorer")
        );
        assert!(explorer.a11y_virtual_parent("explorer#i99").is_none());

        let click = explorer
            .a11y_virtual_event(
                "explorer#i2",
                &UiEvent::Action {
                    name: "click".to_string(),
                    args: Json::obj(),
                },
            )
            .expect("click translation");
        let UiEvent::Action { name, args } = &click else {
            panic!("expected select_index action");
        };
        assert_eq!(name, "select_index");
        assert_eq!(
            args.get("index").and_then(|value| value.as_f64()),
            Some(2.0)
        );

        let activate = explorer
            .a11y_virtual_event(
                "explorer#i2",
                &UiEvent::Action {
                    name: "activate".to_string(),
                    args: Json::obj(),
                },
            )
            .expect("activate translation");
        let UiEvent::Action { name, args } = &activate else {
            panic!("expected activate action");
        };
        assert_eq!(name, "activate");
        assert_eq!(path_arg(args), vec![0, 0, 0]);

        let mut ctx = EventCtx::new(None, Size::new(320.0, 400.0));
        assert_eq!(explorer.event(&mut ctx, &activate), EventResult::Redraw);
        assert_selected_path(&explorer, &[0, 0, 0]);
        assert_eq!(ctx.commands.len(), 2);
        assert_eq!(
            *selected.borrow(),
            vec![("button.rs".to_string(), vec![0, 0, 0])]
        );
        assert_eq!(
            *opened.borrow(),
            vec![("button.rs".to_string(), vec![0, 0, 0])]
        );

        let dir_activate = explorer
            .a11y_virtual_event(
                "explorer#i1",
                &UiEvent::Action {
                    name: "activate".to_string(),
                    args: Json::obj(),
                },
            )
            .expect("directory activate translation");
        let mut dir_ctx = EventCtx::new(None, Size::new(320.0, 400.0));
        assert_eq!(
            explorer.event(&mut dir_ctx, &dir_activate),
            EventResult::Relayout
        );
        assert_selected_path(&explorer, &[0, 0]);
        assert_eq!(explorer.inner().visible_len(), 5);
        assert_eq!(dir_ctx.commands.len(), 1);
        assert_eq!(app_command_parts(&dir_ctx.commands[0]).0, "explorer:select");
        assert_eq!(selected.borrow().len(), 2);
        assert_eq!(opened.borrow().len(), 1);
    }

    #[test]
    fn wrapper_forwards_layout_semantics_and_inner_access() {
        let flex = FlexItem::fill();
        let mut explorer = FileExplorer::new("explorer", sample_entries())
            .label("项目文件")
            .flex_item(flex)
            .typography(crate::typography_test_support::probe_typography());
        assert_eq!(explorer.id(), "explorer");
        assert_eq!(explorer.role(), Role::TREE);
        assert_eq!(explorer.flex(), flex);
        assert_eq!(explorer.semantics().label, "项目文件");

        let rect = arrange(&mut explorer);
        assert_eq!(explorer.rect(), rect);
        assert_eq!(explorer.cursor_at(Pos::new(40.0, 10.0)), Cursor::Pointer);
        assert!(explorer.inner_mut().select_path(&[1]));
        assert_eq!(
            explorer.selected_entry().map(|entry| entry.name.as_str()),
            Some("README.md")
        );
        let inner = explorer.into_inner();
        assert_eq!(inner.id(), "explorer");
        assert_eq!(inner.rect(), rect);
    }
}
