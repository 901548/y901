//! TreeView：层级列表 + 虚拟化。
//!
//! ## 语义约定（先写清楚，避免"文档与实现不一致"）
//!
//! - **只渲染可见行**：`flatten()` 产出"展开且可见"的行 `(路径, 深度)`，渲染只走
//!   `visible_range()` 覆盖的那一段，1000 行也只画视口内的几行。
//! - **选中用路径**（`Vec<usize>`，从根开始的子索引），不是扁平索引——折叠父节点后
//!   扁平索引会整体错位，路径不会。
//! - **折叠父节点时**：若选中项在折叠子树里，选中**保留**（路径仍有效），但该行不可见；
//!   本版不自动跳到父节点，避免"我明明选中了却被改掉"的意外。
//! - **键盘**：Up/Down 在可见行间移动；Right 展开当前项或进入首个子项；Left 折叠当前项
//!   或回到父项。到头/到尾不循环（树里循环会让人失去方向感）。

use y901_ui::{
    Constraints, EventCtx, EventResult, Key, Modifiers, Pos, Rect, RenderCtx, Role, Semantics,
    Size, State, TextMetrics, TextStyle, UiEvent, Widget,
};

/// 每层缩进。
/// 每层缩进的**基准值**（scale = 1.0）。
///
/// **运行时值在 `TreeView::indent` 字段里**（`measure()` 按 DPI 写入）。
/// 保留这个 `pub const` 是为了**不破坏公开 API**（应用层与测试已引用它）。
pub const INDENT: f32 = 16.0;
/// 行高。
/// 行高的**基准值**（scale = 1.0）。
///
/// **运行时值在 `TreeView::row_h` 字段里**（`measure()` 按 DPI 写入）。
/// 保留 `pub const` 为不破坏公开 API。
pub const ROW_H: f32 = 24.0;
/// 展开图标所占宽度。
const CHEVRON: f32 = 16.0;

/// 树节点。
#[derive(Clone, Debug)]
pub struct TreeItem {
    /// 显示文本
    pub label: String,
    /// 子节点
    pub children: Vec<TreeItem>,
    /// 是否展开
    pub expanded: bool,
}

impl TreeItem {
    /// 叶子节点（无子项）。
    pub fn leaf(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            children: Vec::new(),
            expanded: false,
        }
    }

    /// 可展开节点（默认展开）。
    pub fn branch(label: impl Into<String>, children: Vec<TreeItem>) -> Self {
        Self {
            label: label.into(),
            children,
            expanded: true,
        }
    }
}

/// 层级列表控件。
pub struct TreeView {
    id: String,
    /// 无障碍名称（读屏器念它）。空 = 不提供名称（**不再拿 id 顶替**）。
    label: String,
    roots: Vec<TreeItem>,
    /// 选中路径
    selected: Option<Vec<usize>>,
    /// 指针悬停路径（只影响绘制；折叠/删除后自动清除）。
    hovered: Option<Vec<usize>>,
    /// 用户输入改变选中路径时发出的命令（args = {"path": [usize...]}）。
    select_command: Option<y901_ui::Command>,
    /// 垂直滚动偏移（像素）
    scroll_offset: f32,
    /// **行高**（运行时值 = `ROW_H × scale`）。
    row_h: f32,
    /// **每层缩进**（运行时值 = `INDENT × scale`）。
    indent: f32,
    /// **展开箭头尺寸**（运行时值 = `CHEVRON × scale`）。
    chevron: f32,
    rect: Rect,
    /// 扁平化结果：`(路径, 深度)`
    visible: Vec<(Vec<usize>, usize)>,
    /// 在 Flex 中的尺寸约束
    item: y901_ui::FlexItem,
}

impl TreeView {
    /// 设置在 Flex 中的尺寸约束（链式）。
    pub fn flex_item(mut self, item: y901_ui::FlexItem) -> Self {
        self.item = item;
        self
    }
    /// 无障碍名称（读屏器念的名字；空 = 不提供）。
    ///
    /// 语义里曾经写 `format!("tree {}", self.id)`，读屏器会把内部 id 念出来。
    /// 语义里曾经写 `format!("tree {}", self.id)`，读屏器会把内部 id 念出来。
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.label = text.into();
        self
    }

    /// 设置用户交互改变选中路径后的命令：`args = {"path": [usize...]}`。
    ///
    /// 鼠标点击、键盘导航与无障碍选择都会触发；同值不重复发。
    /// 程序侧 [`TreeView::select_path`] 与构造初始状态不会发命令。
    pub fn select_command(mut self, cmd: y901_ui::Command) -> Self {
        self.select_command = Some(cmd);
        self
    }

    /// 创建树视图。
    pub fn new(id: impl Into<String>, roots: Vec<TreeItem>) -> Self {
        let mut t = Self {
            id: id.into(),
            label: String::new(),
            roots,
            selected: None,
            hovered: None,
            select_command: None,
            scroll_offset: 0.0,
            // 初始值 = `scale = 1.0` 下的几何；真实值在 `measure()` 里按 DPI 写入。
            row_h: ROW_H,
            indent: INDENT,
            chevron: CHEVRON,
            rect: Rect::ZERO,
            visible: Vec::new(),
            item: y901_ui::FlexItem::default(),
        };
        t.rebuild();
        t
    }

    /// 可见行数。
    pub fn visible_len(&self) -> usize {
        self.visible.len()
    }

    /// 可见行的路径副本（测试与诊断用）。
    pub fn visible_rows(&self) -> Vec<(Vec<usize>, usize)> {
        self.visible.clone()
    }

    /// 当前选中路径。
    pub fn selected(&self) -> Option<&Vec<usize>> {
        self.selected.as_ref()
    }

    /// 解析合成树项 id（`<id>#i<visible-index>`）。
    fn virtual_index(&self, target: &str) -> Option<usize> {
        target
            .strip_prefix(self.id.as_str())?
            .strip_prefix("#i")?
            .parse()
            .ok()
    }

    /// 重新扁平化：只收集"所有祖先都展开"的节点。
    pub fn rebuild(&mut self) {
        self.visible.clear();
        fn walk(
            items: &[TreeItem],
            depth: usize,
            path: &mut Vec<usize>,
            out: &mut Vec<(Vec<usize>, usize)>,
        ) {
            for (i, item) in items.iter().enumerate() {
                path.push(i);
                out.push((path.clone(), depth));
                if item.expanded && !item.children.is_empty() {
                    walk(&item.children, depth + 1, path, out);
                }
                path.pop();
            }
        }
        let mut path = Vec::new();
        walk(&self.roots, 0, &mut path, &mut self.visible);
        let hovered_visible = self
            .hovered
            .as_ref()
            .is_some_and(|hovered| self.visible.iter().any(|(path, _)| path == hovered));
        if !hovered_visible {
            self.hovered = None;
        }
        // **折叠/删节点后必须把滚动偏移夹回来**：否则 `scroll_offset` 仍指向
        // 已经不存在的行，`visible_range()` 的 `first.min(len)..last` 变成空区间 ——
        // 整个控件只画出背景，而且 `row_at()` 对所有像素返回 None，点击全失效。
        self.clamp_scroll();
    }

    /// 把滚动偏移夹到 `[0, 内容高 - 视口高]`。
    ///
    /// 为什么单独抽出来：`rebuild()`（展开/折叠/增删）与 `arrange()`（窗口变高）
    /// 都会改变"内容高/视口高"，两处都必须夹，否则表现不一致。
    fn clamp_scroll(&mut self) {
        let total = self.visible.len() as f32 * self.row_h;
        let max = (total - self.rect.h).max(0.0);
        if self.scroll_offset > max {
            self.scroll_offset = max;
        }
        if !self.scroll_offset.is_finite() || self.scroll_offset < 0.0 {
            self.scroll_offset = 0.0;
        }
    }

    /// 把**选中行**滚进视口。
    ///
    /// 为什么必须有：`↑/↓` 只改 `selected` 不动滚动偏移 —— 选中行一旦移出视口，
    /// 用户就**看不见自己选的是哪一行**（键盘操作完全失去反馈）。表格那边早就有
    /// 同名逻辑，树视图这边漏了。
    fn scroll_selected_into_view(&mut self) {
        let Some(i) = self.selected_index() else {
            return;
        };
        if self.row_h <= 0.0 {
            return;
        }
        let top = i as f32 * self.row_h;
        let bottom = top + self.row_h;
        let max = (self.visible.len() as f32 * self.row_h - self.rect.h).max(0.0);
        if top < self.scroll_offset {
            self.scroll_offset = top.max(0.0);
        } else if bottom > self.scroll_offset + self.rect.h {
            self.scroll_offset = (bottom - self.rect.h).clamp(0.0, max);
        }
    }

    /// 视口内应绘制的行范围（虚拟化的核心）。
    pub fn visible_range(&self) -> std::ops::Range<usize> {
        if self.row_h <= 0.0 || self.visible.is_empty() {
            return 0..0;
        }
        let h = self.rect.h.max(0.0);
        let first = (self.scroll_offset / self.row_h).floor().max(0.0) as usize;
        let count = (h / self.row_h).ceil() as usize;
        let last = (first + count + 1).min(self.visible.len());
        first.min(self.visible.len())..last
    }

    /// 深度 `depth` 的行的文字起始 x（相对自身矩形）。
    ///
    /// 抽成公开函数的理由：缩进是外观契约，测试与使用方都需要能验证它，
    /// 而不应去重算 `depth * INDENT + CHEVRON` 这个公式。
    pub fn text_x(&self, depth: usize) -> f32 {
        // 读**实例字段**（已按 DPI 写入），不读常量。
        // `2.0` 是**箭头与文字之间的固定间隙**（视觉细节，不随 scale）。
        self.rect.x + depth as f32 * self.indent + self.chevron + 2.0
    }

    /// 第 `i` 行（扁平索引）的矩形。
    pub fn row_rect(&self, i: usize) -> Option<Rect> {
        if i >= self.visible.len() {
            return None;
        }
        Some(Rect::new(
            self.rect.x,
            self.rect.y + i as f32 * self.row_h - self.scroll_offset,
            self.rect.w.max(0.0),
            self.row_h,
        ))
    }

    /// 屏幕 y 坐标 → 扁平行索引（越界返回 None）。
    pub fn row_at(&self, pos: Pos) -> Option<usize> {
        if !self.rect.contains(pos) {
            return None;
        }
        let i = ((pos.y - self.rect.y + self.scroll_offset) / self.row_h).floor();
        if i < 0.0 {
            return None;
        }
        let i = i as usize;
        if i < self.visible.len() {
            Some(i)
        } else {
            None
        }
    }

    /// 按路径取节点。
    fn item_at(&self, path: &[usize]) -> Option<&TreeItem> {
        let mut items: &[TreeItem] = &self.roots;
        let mut node: &TreeItem = items.first()?;
        for (k, &i) in path.iter().enumerate() {
            node = items.get(i)?;
            if k + 1 < path.len() {
                items = &node.children;
            }
        }
        Some(node)
    }

    /// 按路径取节点的可变引用。
    fn item_at_mut(&mut self, path: &[usize]) -> Option<&mut TreeItem> {
        let mut items = &mut self.roots;
        let mut idx = 0usize;
        loop {
            let i = *path.get(idx)?;
            if idx + 1 == path.len() {
                return items.get_mut(i);
            }
            let item = items.get_mut(i)?;
            items = &mut item.children;
            idx += 1;
        }
    }

    /// 切换某路径的展开状态。
    pub fn toggle_expanded(&mut self, path: &[usize]) -> bool {
        let Some(item) = self.item_at_mut(path) else {
            return false;
        };
        if item.children.is_empty() {
            return false;
        }
        item.expanded = !item.expanded;
        self.rebuild();
        true
    }

    /// 程序侧选中某个路径（必须当前可见）。
    ///
    /// 返回 `true` = 路径命中并已设置（同值重选也返回 `true`）。本方法不经过
    /// 用户输入命令出口，因此不会发 [`TreeView::select_command`]；无效路径保持原选择。
    pub fn select_path(&mut self, path: &[usize]) -> bool {
        if !self.visible.iter().any(|(visible, _)| visible == path) {
            return false;
        }
        self.selected = Some(path.to_vec());
        true
    }

    /// 发送当前选中路径；没有配置命令时是空操作。
    fn emit_select_command(&self, ctx: &mut EventCtx) {
        let Some(cmd) = self.select_command.as_ref() else {
            return;
        };
        let Some(path) = self.selected.as_deref() else {
            return;
        };
        let path = y901_ui::json::Json::Arr(
            path.iter()
                .map(|index| y901_ui::json::Json::Num(*index as f64))
                .collect(),
        );
        let args = y901_ui::json::Json::obj().set("path", path);
        ctx.emit_command(crate::command_with_args(cmd, args));
    }

    /// 选中项在扁平列表里的下标。
    fn selected_index(&self) -> Option<usize> {
        let sel = self.selected.as_ref()?;
        self.visible.iter().position(|(p, _)| p == sel)
    }

    fn handle_event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        match event {
            UiEvent::MouseDown { pos, .. } => {
                let Some(i) = self.row_at(*pos) else {
                    return EventResult::Ignored;
                };
                let (path, depth) = self.visible[i].clone();
                ctx.request_focus(self.id.clone());
                // 点展开图标区域（缩进之后、文字之前的 16px）→ 切换展开
                let x0 = self.rect.x + depth as f32 * self.indent;
                if pos.x >= x0 && pos.x < x0 + self.chevron && self.toggle_expanded(&path) {
                    return EventResult::Relayout;
                }
                self.selected = Some(path);
                EventResult::Redraw
            }
            UiEvent::MouseMove { pos } => {
                let next = self
                    .row_at(*pos)
                    .and_then(|i| self.visible.get(i))
                    .map(|(path, _)| path.clone());
                if self.hovered == next {
                    EventResult::Ignored
                } else {
                    self.hovered = next;
                    EventResult::Redraw
                }
            }
            UiEvent::MouseLeave => {
                if self.hovered.take().is_some() {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::Focus(focused) => {
                let _ = focused;
                EventResult::Redraw
            }
            UiEvent::Key { key, modifiers } | UiEvent::KeyRepeat { key, modifiers } => {
                if *modifiers != Modifiers::default() {
                    return EventResult::Ignored;
                }
                match key {
                    Key::Down => {
                        let next = match self.selected_index() {
                            Some(i) if i + 1 < self.visible.len() => i + 1,
                            Some(_) => return EventResult::Ignored,
                            None if !self.visible.is_empty() => 0,
                            None => return EventResult::Ignored,
                        };
                        self.selected = Some(self.visible[next].0.clone());
                        self.scroll_selected_into_view();
                        EventResult::Redraw
                    }
                    Key::Up => {
                        let next = match self.selected_index() {
                            Some(i) if i > 0 => i - 1,
                            Some(_) => return EventResult::Ignored,
                            None if !self.visible.is_empty() => 0,
                            None => return EventResult::Ignored,
                        };
                        self.selected = Some(self.visible[next].0.clone());
                        self.scroll_selected_into_view();
                        EventResult::Redraw
                    }
                    Key::Right => {
                        let Some(i) = self.selected_index() else {
                            return EventResult::Ignored;
                        };
                        let (path, _) = self.visible[i].clone();
                        if let Some(item) = self.item_at(&path) {
                            if !item.children.is_empty() && !item.expanded {
                                self.toggle_expanded(&path);
                                return EventResult::Relayout;
                            }
                            if item.expanded && i + 1 < self.visible.len() {
                                // 进入首个子项
                                self.selected = Some(self.visible[i + 1].0.clone());
                                self.scroll_selected_into_view();
                                return EventResult::Redraw;
                            }
                        }
                        EventResult::Ignored
                    }
                    Key::Left => {
                        let Some(i) = self.selected_index() else {
                            return EventResult::Ignored;
                        };
                        let (path, _) = self.visible[i].clone();
                        if let Some(item) = self.item_at(&path) {
                            if item.expanded && !item.children.is_empty() {
                                self.toggle_expanded(&path);
                                return EventResult::Relayout;
                            }
                        }
                        if path.len() > 1 {
                            self.selected = Some(path[..path.len() - 1].to_vec());
                            self.scroll_selected_into_view();
                            return EventResult::Redraw;
                        }
                        EventResult::Ignored
                    }
                    // `Home` / `End`：跳到首/末行（并滚进视口）。
                    Key::Home | Key::End => {
                        if self.visible.is_empty() {
                            return EventResult::Ignored;
                        }
                        let idx = if *key == Key::Home {
                            0
                        } else {
                            self.visible.len() - 1
                        };
                        let path = self.visible[idx].0.clone();
                        if self.selected.as_deref() == Some(path.as_slice()) {
                            return EventResult::Handled;
                        }
                        self.selected = Some(path);
                        self.scroll_selected_into_view();
                        EventResult::Redraw
                    }
                    _ => EventResult::Ignored,
                }
            }
            UiEvent::Wheel { delta, .. } => {
                let total = self.visible.len() as f32 * self.row_h;
                let max = (total - self.rect.h).max(0.0);
                let next = (self.scroll_offset - delta * self.row_h).clamp(0.0, max.max(0.0));
                if (next - self.scroll_offset).abs() > 0.01 {
                    self.scroll_offset = next;
                    return EventResult::Redraw;
                }
                EventResult::Ignored
            }
            UiEvent::Action { name, args } if name == "select_index" => {
                let index = args.get("index").and_then(|v| v.as_f64()).unwrap_or(-1.0);
                if index < 0.0 || index as usize >= self.visible.len() {
                    return EventResult::Ignored;
                }
                // 虚拟树项与鼠标点击同路径：读屏器选择后焦点归树。
                ctx.request_focus(self.id.clone());
                let path = self.visible[index as usize].0.clone();
                if self.selected.as_ref() == Some(&path) {
                    return EventResult::Handled;
                }
                self.selected = Some(path);
                self.scroll_selected_into_view();
                EventResult::Redraw
            }
            UiEvent::Action { name, args } if name == "set_expanded" => {
                let index = args.get("index").and_then(|v| v.as_f64()).unwrap_or(-1.0);
                let expanded = args
                    .get("expanded")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if index < 0.0 || index as usize >= self.visible.len() {
                    return EventResult::Ignored;
                }
                // 展开/折叠同样是用户激活；即使当前已是目标状态也要归焦。
                ctx.request_focus(self.id.clone());
                let path = self.visible[index as usize].0.clone();
                let Some(item) = self.item_at(&path) else {
                    return EventResult::Ignored;
                };
                if item.children.is_empty() || item.expanded == expanded {
                    return EventResult::Handled;
                }
                if self.toggle_expanded(&path) {
                    EventResult::Relayout
                } else {
                    EventResult::Handled
                }
            }
            _ => EventResult::Ignored,
        }
    }
}

impl Widget for TreeView {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        // **语义角色**：读屏器按"树"播报（配色仍走 list 槽，见 `Theme::slot`）。
        Role::TREE
    }

    fn focusable(&self) -> bool {
        true
    }

    fn measure(
        &mut self,
        m: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        // **DPI 缩放写入**（这里是唯一写入点）。
        //
        // 为何用实例字段而不是给方法加 `scale` 参数：
        // `text_x` / `row_rect` / `row_at` / `visible_range` 是 **`pub` 且 `&self`**，
        // 调用方（应用层、测试）拿不到 `ctx`/`metrics`，
        // 加参数就是**破坏公开 API**。`row_h` 本来就是字段，把同类信息放在一起最一致。
        let scale = m.scale();
        self.row_h = ROW_H * scale;
        self.indent = INDENT * scale;
        self.chevron = CHEVRON * scale;

        let h = (self.visible.len() as f32 * self.row_h).min(c.max.h);
        c.constrain(Size::new(c.max.w, h))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        _m: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
        // 视口变高 → 可滚动距离变小：不夹的话滚到底后窗口拉高，内容会整体偏上留白。
        self.clamp_scroll();
    }

    fn flex(&self) -> y901_ui::FlexItem {
        self.item
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        let previous = self.selected.clone();
        let result = self.handle_event(ctx, event);
        if self.selected != previous {
            self.emit_select_command(ctx);
        }
        result
    }

    /// 树的**可见项**进无障碍树（扁平化后的行不是真实 widget）。
    ///
    /// 每项带 `level` 与 `expanded`，读屏器才知道层级与可展开性；
    /// 只导出可见范围，理由同表格。
    fn a11y_virtual_children(&self) -> Vec<y901_ui::NodeInfo> {
        use y901_ui::{Role, Semantics};
        if self.visible.is_empty() || self.row_h <= 0.0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        for i in self.visible_range() {
            let Some((path, depth)) = self.visible.get(i) else {
                continue;
            };
            let Some(item) = self.item_at(path) else {
                continue;
            };
            let Some(r) = self.row_rect(i) else {
                continue;
            };
            let mut sem = Semantics::default()
                .exposed(true)
                .label(item.label.clone())
                .prop("level", depth.to_string());
            if !item.children.is_empty() {
                sem = sem
                    .prop("expandable", "true")
                    .expanded(item.expanded)
                    .action(if item.expanded { "collapse" } else { "expand" });
            }
            sem = sem.action("click");
            if self.selected.as_deref() == Some(path.as_slice()) {
                // `state` 是框架的通用 JSON 状态；`selected` 才是 ARIA 的
                // `aria-selected` 来源。两者都保留：前者兼容既有 RPC 消费者，
                // 后者让读屏器知道当前树项已被选中。
                sem = sem.state("selected", true).selected(true);
            }
            out.push(y901_ui::NodeInfo {
                id: format!("{}#i{}", self.id, i),
                role: Role::TREE_ITEM,
                rect: r,
                focused: false,
                semantics: sem,
                active_descendant: None,
                children: Vec::new(),
            });
        }
        out
    }

    fn a11y_virtual_parent(&self, target: &str) -> Option<String> {
        self.virtual_index(target).map(|_| self.id.clone())
    }

    fn a11y_virtual_event(&self, target: &str, event: &UiEvent) -> Option<UiEvent> {
        let index = self.virtual_index(target)?;
        match event {
            UiEvent::Action { name, .. } if name == "click" => Some(UiEvent::Action {
                name: "select_index".to_string(),
                args: y901_ui::Json::obj().set("index", index as i32),
            }),
            UiEvent::Action { name, .. } if name == "expand" || name == "collapse" => {
                Some(UiEvent::Action {
                    name: "set_expanded".to_string(),
                    args: y901_ui::Json::obj()
                        .set("index", index as i32)
                        .set("expanded", name == "expand"),
                })
            }
            _ => None,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        let normal = ctx.theme().style(Role::LIST, State::Normal);
        let selected = ctx.theme().style(Role::LIST, State::Selected);
        let hovered = ctx.theme().style(Role::LIST, State::Hovered);
        let style = TextStyle::fg(normal.fg);

        // 只画可见范围内的行（虚拟化）。
        ctx.push_clip(self.rect);
        for i in self.visible_range() {
            let Some(r) = self.row_rect(i) else {
                continue;
            };
            if r.bottom() < self.rect.y || r.y > self.rect.bottom() {
                continue;
            }
            let (path, depth) = self.visible[i].clone();
            let is_sel = self.selected.as_ref() == Some(&path);
            if is_sel {
                ctx.fill_rect(r, selected.bg);
            } else if self.hovered.as_ref() == Some(&path) {
                ctx.fill_rect(r, hovered.bg);
            }

            let x0 = r.x + depth as f32 * self.indent;
            // 展开图标：用逐行短条拼一个三角形（没有旋转图元）。
            let expanded = self
                .item_at(&path)
                .map(|it| !it.children.is_empty() && it.expanded)
                .unwrap_or(false);
            let has_children = self
                .item_at(&path)
                .map(|it| !it.children.is_empty())
                .unwrap_or(false);
            if has_children {
                let cy = r.y + r.h * 0.5;
                let cx = x0 + self.chevron * 0.5;
                let color = normal.fg;
                let unit = self.chevron / CHEVRON;
                let thickness = unit.max(1.0);
                for k in 0..5 {
                    let w = (6.0 - k as f32) * unit;
                    let y = if expanded {
                        cy - 3.0 * unit + k as f32 * unit
                    } else {
                        // 收起：向右的三角
                        continue;
                    };
                    ctx.fill_rect(Rect::new(cx - w * 0.5, y, w, thickness), color);
                }
                if !expanded {
                    for k in 0..5 {
                        let h = (6.0 - k as f32) * unit;
                        let x = cx - 3.0 * unit + k as f32 * unit;
                        ctx.fill_rect(Rect::new(x, cy - h * 0.5, thickness, h), color);
                    }
                }
            }

            let label = self
                .item_at(&path)
                .map(|it| it.label.clone())
                .unwrap_or_default();
            let tx = self.text_x(depth);
            let ty = r.y + (r.h - ctx.line_height(&style)) * 0.5;
            let direction = y901_ui::bidi_paragraph_direction(&label);
            ctx.draw_text_directional(Pos::new(tx, ty), &label, &style, direction);
        }
        ctx.pop_clip();
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn semantics(&self) -> Semantics {
        let mut sem = Semantics::default()
            .exposed(true)
            .label(self.label.clone())
            .value(
                self.selected
                    .as_ref()
                    .map(|p| {
                        p.iter()
                            .map(|i| i.to_string())
                            .collect::<Vec<_>>()
                            .join(".")
                    })
                    .unwrap_or_default(),
            )
            .prop("visible_rows", self.visible.len().to_string());
        // 活动后代 = 选中项（与 `a11y_virtual_children` 合成的树项 id 同构）。
        // 无选中时不要生成悬空引用。
        if let Some(i) = self.selected_index() {
            sem = sem.active_descendant(format!("{}#i{}", self.id, i));
        }
        sem
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_render::soft::SoftBackend;
    use y901_render::MyFontEngine;
    use y901_ui::UiTree;

    const W: u32 = 240;
    const H: u32 = 200;

    fn soft() -> SoftBackend {
        let (cw, ch) = y901_render::cell_metrics_for(15.0);
        let cell = Size::new(cw, ch);
        let engine = MyFontEngine::new(crate::test_fonts::latin(), 15.0, cell).expect("engine");
        SoftBackend::new_headless(W, H, Box::new(engine), cell).expect("soft")
    }

    /// 一棵 2 层树：root 展开，两个子项。
    fn two_level() -> Vec<TreeItem> {
        vec![TreeItem::branch(
            "父节点",
            vec![TreeItem::leaf("子项A"), TreeItem::leaf("子项B")],
        )]
    }

    #[test]
    fn flatten_only_includes_expanded_branches() {
        let mut t = TreeView::new("t", two_level());
        assert_eq!(t.visible_len(), 3, "展开时应是 父 + 2 子");

        let collapsed = t.toggle_expanded(&[0]);
        assert!(collapsed);
        assert_eq!(t.visible_len(), 1, "折叠后只应剩父节点");
        let rows = t.visible_rows();
        assert_eq!(rows[0].1, 0, "父节点深度 0");
    }

    #[test]
    fn hover_tracks_rows_clears_on_leave_and_collapse() {
        use y901_ui::layout::LayoutCache;

        let mut t = TreeView::new("t", two_level());
        let mut cache = LayoutCache::new();
        let m = soft();
        t.measure(
            &m,
            Constraints::loose(Size::new(W as f32, H as f32)),
            &mut cache,
        );
        t.arrange(Rect::new(0.0, 0.0, W as f32, H as f32), &m, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(W as f32, H as f32));

        let parent = Pos::new(40.0, ROW_H * 0.5);
        let child = Pos::new(60.0, ROW_H * 1.5);
        assert_eq!(
            t.event(&mut ctx, &UiEvent::MouseMove { pos: parent }),
            EventResult::Redraw
        );
        assert_eq!(t.hovered.as_deref(), Some(&[0usize][..]));
        assert_eq!(
            t.event(&mut ctx, &UiEvent::MouseMove { pos: parent }),
            EventResult::Ignored
        );
        assert_eq!(
            t.event(&mut ctx, &UiEvent::MouseMove { pos: child }),
            EventResult::Redraw
        );
        assert_eq!(
            t.hovered.as_deref(),
            Some(&[0usize, 0usize][..]),
            "hover 必须按路径跟踪，而不是固定首行"
        );
        assert_eq!(t.event(&mut ctx, &UiEvent::MouseLeave), EventResult::Redraw);
        assert!(t.hovered.is_none());

        let _ = t.event(&mut ctx, &UiEvent::MouseMove { pos: child });
        assert_eq!(t.hovered.as_deref(), Some(&[0usize, 0usize][..]));
        assert!(t.toggle_expanded(&[0]));
        assert!(
            t.hovered.is_none(),
            "折叠后不可见行的 hover 必须清除，避免重建后悬停错误行"
        );
    }

    #[test]
    fn dpi_measure_scales_row_indent_and_chevron_together() {
        use y901_ui::layout::LayoutCache;

        struct Scaled(f32);
        impl TextMetrics for Scaled {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 8.0 * self.0, 16.0 * self.0)
            }
            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0 * self.0
            }
            fn scale(&self) -> f32 {
                self.0
            }
        }

        let mut t = TreeView::new("t", two_level());
        let mut cache = LayoutCache::new();
        let metrics = Scaled(2.0);
        let size = t.measure(
            &metrics,
            Constraints::loose(Size::new(400.0, 300.0)),
            &mut cache,
        );
        t.arrange(Rect::from_size(size), &metrics, &mut cache);
        assert_eq!(t.row_h, ROW_H * 2.0);
        assert_eq!(t.indent, INDENT * 2.0);
        assert_eq!(t.chevron, CHEVRON * 2.0);
    }

    #[test]
    fn thousand_children_are_virtualized() {
        // 1000 个子项：展开后扁平 1001 行，但可见范围只覆盖视口
        let children: Vec<TreeItem> = (0..1000)
            .map(|i| TreeItem::leaf(format!("item {i}")))
            .collect();
        let mut t = TreeView::new("t", vec![TreeItem::branch("root", children)]);
        t.rect = Rect::new(0.0, 0.0, 200.0, 100.0);
        assert_eq!(t.visible_len(), 1001);

        let range = t.visible_range();
        let count = range.end - range.start;
        eprintln!("[tree] 1001 行中可见范围 = {range:?}（{count} 行）");
        assert!(
            count <= 6,
            "视口 100px / 行高 24px 应只覆盖约 5 行，实际 {count}"
        );
    }

    #[test]
    fn visible_range_follows_scroll() {
        let children: Vec<TreeItem> = (0..100).map(|i| TreeItem::leaf(format!("i{i}"))).collect();
        let mut t = TreeView::new("t", vec![TreeItem::branch("root", children)]);
        t.rect = Rect::new(0.0, 0.0, 200.0, 96.0);
        let r0 = t.visible_range();
        t.scroll_offset = ROW_H * 10.0;
        let r1 = t.visible_range();
        assert!(
            r1.start >= 10,
            "滚动 10 行后起始行应 >= 10，实际 {}",
            r1.start
        );
        assert!(r0.start < r1.start);
    }

    #[test]
    fn row_at_maps_y_to_index() {
        let mut t = TreeView::new("t", two_level());
        t.rect = Rect::new(0.0, 0.0, 200.0, 100.0);
        assert_eq!(t.row_at(Pos::new(10.0, 5.0)), Some(0));
        assert_eq!(t.row_at(Pos::new(10.0, ROW_H + 5.0)), Some(1));
        assert_eq!(t.row_at(Pos::new(500.0, 5.0)), None, "越界应 None");
    }

    #[test]
    fn clicking_a_row_selects_it() {
        let mut t = TreeView::new("t", two_level());
        t.rect = Rect::new(0.0, 0.0, 200.0, 100.0);
        assert!(t.select_path(&[0, 1]), "子项应可选中");
        assert_eq!(t.selected(), Some(&vec![0, 1]));
        assert!(!t.select_path(&[9]), "不可见的路径不应被选中");
    }

    fn assert_path_command(ctx: &EventCtx, expected: &[usize]) {
        assert_eq!(ctx.commands.len(), 1, "一次用户事件最多发一条命令");
        let Some(y901_ui::Command::App { name, args }) = ctx.commands.first() else {
            panic!("应发出应用级命令");
        };
        assert_eq!(name, "tree:selected");
        let Some(y901_ui::Json::Arr(items)) = args.get("path") else {
            panic!("命令参数 path 必须是数组");
        };
        let actual: Vec<usize> = items
            .iter()
            .map(|item| item.as_f64().expect("path 元素应为数值") as usize)
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn mouse_click_selects_and_emits_path_command() {
        let mut tree = TreeView::new("t", two_level())
            .select_command(y901_ui::Command::app("tree:selected", y901_ui::Json::Null));
        tree.rect = Rect::new(0.0, 0.0, 200.0, 100.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));

        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(100.0, 2.0 * ROW_H + 5.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(tree.selected(), Some(&vec![0, 1]));
        assert_path_command(&ctx, &[0, 1]);
    }

    #[test]
    fn keyboard_selection_change_emits_path_command_once() {
        let mut tree = TreeView::new("t", two_level())
            .select_command(y901_ui::Command::app("tree:selected", y901_ui::Json::Null));
        tree.rect = Rect::new(0.0, 0.0, 200.0, 100.0);
        assert!(tree.select_path(&[0, 0]));

        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::Key {
                    key: Key::Down,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(tree.selected(), Some(&vec![0, 1]));
        assert_path_command(&ctx, &[0, 1]);
    }

    #[test]
    fn a11y_select_index_emits_path_command() {
        let mut tree = TreeView::new("t", two_level())
            .select_command(y901_ui::Command::app("tree:selected", y901_ui::Json::Null));
        tree.rect = Rect::new(0.0, 0.0, 200.0, 100.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));

        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "select_index".to_string(),
                    args: y901_ui::Json::obj().set("index", 2),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(tree.selected(), Some(&vec![0, 1]));
        assert_path_command(&ctx, &[0, 1]);
    }

    #[test]
    fn programmatic_select_path_is_silent_and_requires_a_visible_path() {
        let mut tree = UiTree::new(Box::new(
            TreeView::new("t", two_level())
                .select_command(y901_ui::Command::app("tree:selected", y901_ui::Json::Null)),
        ));
        assert!(tree.drain_commands().is_empty(), "构造初始状态不能发命令");

        {
            let node = tree.node_as_mut::<TreeView>("t").expect("能拿到 TreeView");
            assert!(node.select_path(&[0, 1]));
            assert_eq!(node.selected(), Some(&vec![0, 1]));

            assert!(!node.select_path(&[9]), "不存在的路径必须静默失败");
            assert_eq!(node.selected(), Some(&vec![0, 1]), "失败时保持原选择");
            assert!(node.select_path(&[0, 1]), "命中即可，同值重选也返回 true");
            assert!(node.toggle_expanded(&[0]));
            assert!(!node.select_path(&[0, 1]), "不可见的子路径不能被程序选中");
            assert_eq!(node.selected(), Some(&vec![0, 1]), "无效路径保持原选择");
            assert!(node.select_path(&[0]), "可见的父路径应可选中");
            assert_eq!(node.selected(), Some(&vec![0]));
        }
        assert!(tree.drain_commands().is_empty());
    }

    #[test]
    fn tree_without_select_command_keeps_event_behavior() {
        let mut tree = TreeView::new("t", two_level());
        tree.rect = Rect::new(0.0, 0.0, 200.0, 100.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));

        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(100.0, 2.0 * ROW_H + 5.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(tree.selected(), Some(&vec![0, 1]));
        assert!(ctx.commands.is_empty());
    }

    #[test]
    fn selected_tree_item_reports_aria_selected_and_active_descendant() {
        let mut t = TreeView::new("t", two_level()).label("文件树");
        t.rect = Rect::new(0.0, 0.0, 200.0, 100.0);
        assert!(
            t.semantics().active_descendant.is_none(),
            "无选中时不应报悬空的活动树项"
        );

        assert!(t.select_path(&[0, 1]));
        let sem = t.semantics();
        assert_eq!(sem.label, "文件树");
        assert_eq!(
            sem.active_descendant.as_deref(),
            Some("t#i2"),
            "活动树项 id 必须与虚拟子节点一致"
        );
        let selected = t
            .a11y_virtual_children()
            .into_iter()
            .find(|node| node.semantics.selected == Some(true))
            .expect("应有一个选中的树项");
        assert_eq!(selected.semantics.label, "子项B");
        assert_eq!(selected.id, "t#i2");
    }

    #[test]
    fn aria_default_activation_selects_and_expands_exactly_once() {
        let roots = vec![TreeItem {
            label: "根".to_string(),
            children: vec![TreeItem::leaf("子项")],
            expanded: false,
        }];
        let mut tree = TreeView::new("t", roots);
        tree.rect = Rect::new(0.0, 0.0, 200.0, 100.0);

        let click = tree
            .a11y_virtual_event(
                "t#i0",
                &UiEvent::Action {
                    name: "click".to_string(),
                    args: y901_ui::Json::obj(),
                },
            )
            .expect("treeitem click translation");
        let expand = tree
            .a11y_virtual_event(
                "t#i0",
                &UiEvent::Action {
                    name: "expand".to_string(),
                    args: y901_ui::Json::obj(),
                },
            )
            .expect("treeitem expand translation");
        let click_name = match &click {
            UiEvent::Action { name, .. } => name.as_str(),
            _ => panic!("预期 click 动作，实际 {click:?}"),
        };
        let expand_name = match &expand {
            UiEvent::Action { name, .. } => name.as_str(),
            _ => panic!("预期 expand 动作，实际 {expand:?}"),
        };
        assert_eq!(
            (click_name, expand_name),
            ("select_index", "set_expanded"),
            "Web 默认激活先选择、再展开，不能把 click 当成第二次展开"
        );

        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(tree.event(&mut ctx, &click), EventResult::Redraw);
        assert_eq!(tree.selected(), Some(&vec![0]));
        assert_eq!(tree.visible_len(), 1, "选择本身不能展开");

        assert_eq!(tree.event(&mut ctx, &expand), EventResult::Relayout);
        assert_eq!(tree.visible_len(), 2, "展开只发生一次");

        let collapse = tree
            .a11y_virtual_event(
                "t#i0",
                &UiEvent::Action {
                    name: "collapse".to_string(),
                    args: y901_ui::Json::obj(),
                },
            )
            .expect("treeitem collapse translation");
        assert_eq!(
            match &collapse {
                UiEvent::Action { name, .. } => name.as_str(),
                _ => panic!("预期 collapse 动作，实际 {collapse:?}"),
            },
            "set_expanded"
        );
        assert_eq!(tree.event(&mut ctx, &collapse), EventResult::Relayout);
        assert_eq!(tree.visible_len(), 1, "下一次激活只折叠一次");
    }

    #[test]
    fn child_text_is_indented_one_level() {
        // 纯几何断言：子项的文字起始 x 必须比父项多 INDENT。
        //
        // 为什么不用像素：实测发现 **SoftBackend 在这个无头夹具下不产生字形像素**
        // （只有实心矩形的展开三角形有墨，文字区域全空；已在报告里记为发现，不在本轮调）。
        let mut t = TreeView::new("t", two_level());
        t.rect = Rect::new(0.0, 0.0, 200.0, 3.0 * ROW_H);
        let parent_x = t.text_x(0);
        let child_x = t.text_x(1);
        assert!(
            (child_x - parent_x - INDENT).abs() < 0.01,
            "子项文字应比父项多 {INDENT}px，实际 {child_x} - {parent_x} = {}",
            child_x - parent_x
        );
    }

    #[test]
    fn collapsing_hides_child_rows_in_pixels() {
        let mut s = soft();
        let mut tree = UiTree::new(Box::new(TreeView::new("t", two_level())));
        tree.layout(Size::new(W as f32, H as f32), &s);
        tree.invalidate_all();
        s.clear();
        tree.render(&mut s);
        let rows_expanded = ink_rows(&s);

        // 折叠根节点
        tree.node_as_mut::<TreeView>("t")
            .expect("能拿到 TreeView")
            .toggle_expanded(&[0]);
        tree.invalidate_all();
        s.clear();
        tree.render(&mut s);
        let rows_collapsed = ink_rows(&s);

        eprintln!("[tree] 展开时有墨迹的行数={rows_expanded}，折叠后={rows_collapsed}");
        assert!(
            rows_collapsed < rows_expanded,
            "折叠后行数应减少：{rows_expanded} -> {rows_collapsed}"
        );
    }

    /// 有墨迹（非背景）的行数。
    fn ink_rows(s: &SoftBackend) -> usize {
        let bg = s.pixel(W - 1, H - 1).expect("bg");
        let mut n = 0;
        for y in 0..H {
            let mut ink = false;
            for x in 0..W {
                if s.pixel(x, y).expect("px") != bg {
                    ink = true;
                    break;
                }
            }
            if ink {
                n += 1;
            }
        }
        n
    }
}
