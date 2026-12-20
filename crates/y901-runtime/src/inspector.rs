//! 原生桌面 Inspector overlay。
//!
//! Inspector 只在 `desktop-debug` 构建中存在。关闭时每帧只扫描本帧原始输入
//! 查找开关/导出快捷键；没有绑定键就直接返回，不建 kept 缓冲、不遍历树、
//! 不分配、不读时钟。打开后它在业务树之外生成一份只读显示数据，由后端在
//! 当前帧画面之后绘制，因此不进入业务命中、焦点或无障碍树。

use std::collections::VecDeque;

use y901_ui::{
    tree::DebugNodeOrigin, Color, DebugInspectNode, Key, Pos, Rect, RenderCtx, Size, TextStyle,
    UiTree,
};

use crate::render_stats::{RenderStats, Stage, StageId};
use crate::RawEvent;

/// Inspector 默认快捷键：F12。
pub const DEFAULT_INSPECTOR_SHORTCUT: Key = Key::Function(12);

/// Inspector 默认诊断包导出快捷键：F2。
///
/// 导出请求只生成脱敏 JSON，不复制业务文本；接收器由
/// [`crate::debug::DebugProbe::set_diagnostic_sink`] 配置。
pub const DEFAULT_EXPORT_SHORTCUT: Key = Key::Function(2);

const PANEL_MARGIN: f32 = 8.0;
const PANEL_PADDING: f32 = 10.0;
const PANEL_WIDTH: f32 = 460.0;
const HEADER_HEIGHT: f32 = 54.0;
const DETAIL_MAX_HEIGHT: f32 = 178.0;
const ROW_HEIGHT: f32 = 18.0;
const TIMELINE_CAPACITY: usize = 120;
const TIMELINE_HEIGHT: f32 = 34.0;
const EXPORT_BUTTON_WIDTH: f32 = 116.0;
const EXPORT_BUTTON_HEIGHT: f32 = 22.0;
const EXPORT_FEEDBACK_FRAMES: u8 = 24;
const DEFAULT_SLOW_FRAME_US: u64 = 16_700;
const DEFAULT_RECENT_ACTIONS: usize = 8;
const MAX_RECENT_ACTIONS: usize = 128;

/// Inspector 启动选项。
///
/// 只有同时绑定 [`crate::debug::DebugProbe`] 且启用 `desktop-debug` 时才会
/// 创建控制器。生产构建没有这两个入口，因此无法通过快捷键打开 Inspector。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InspectorOptions {
    enabled: bool,
    shortcut: Key,
    export_shortcut: Key,
    panel_width: f32,
    max_nodes: usize,
    slow_frame_us: u64,
    recent_actions: usize,
}

impl InspectorOptions {
    /// 默认配置：启用，F12，宽 460 DIP，最多展示 1024 个节点。
    pub fn new() -> Self {
        Self::default()
    }

    /// 明确关闭 Inspector。
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            ..Self::default()
        }
    }

    /// 是否允许打开。
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// 覆盖开关快捷键。
    pub fn shortcut(mut self, shortcut: Key) -> Self {
        self.shortcut = shortcut;
        self
    }

    /// 覆盖诊断包导出快捷键。
    ///
    /// 默认 F2；只在 Inspector 打开时生效，并会消费该按键。与开关快捷键
    /// 相同时开关优先，导出快捷键不会触发。
    pub fn export_shortcut(mut self, shortcut: Key) -> Self {
        self.export_shortcut = shortcut;
        self
    }

    /// 覆盖面板宽度（DIP）；运行时按视口夹到可用范围。
    pub fn panel_width(mut self, width: f32) -> Self {
        self.panel_width = if width.is_finite() {
            width.clamp(280.0, 960.0)
        } else {
            PANEL_WIDTH
        };
        self
    }

    /// 覆盖单帧最多导出的节点数。
    pub fn max_nodes(mut self, max_nodes: usize) -> Self {
        self.max_nodes = max_nodes.clamp(32, y901_ui::DEBUG_INSPECT_MAX_NODES);
        self
    }

    /// 覆盖慢帧阈值（微秒）。`elapsed_us` 严格大于该值的帧会在时间线条带中标红。
    ///
    /// 默认 16 700 µs，即 60fps 预算。
    pub fn slow_frame_us(mut self, micros: u64) -> Self {
        self.slow_frame_us = micros;
        self
    }

    /// 覆盖每帧最多保留的最近 action 摘要数量。
    ///
    /// 默认 8；上限为 action trace 环的 128 条。设为 0 时不采集 action 摘要。
    pub fn recent_actions(mut self, count: usize) -> Self {
        self.recent_actions = count.min(MAX_RECENT_ACTIONS);
        self
    }

    /// 当前快捷键。
    pub fn shortcut_key(&self) -> Key {
        self.shortcut
    }

    /// 当前诊断包导出快捷键。
    pub fn export_shortcut_key(&self) -> Key {
        self.export_shortcut
    }

    /// 当前是否启用。
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// 当前慢帧阈值（微秒）。
    pub fn slow_frame_threshold_us(&self) -> u64 {
        self.slow_frame_us
    }

    /// 当前每帧 action 摘要上限。
    pub fn recent_action_limit(&self) -> usize {
        self.recent_actions
    }
}

impl Default for InspectorOptions {
    fn default() -> Self {
        Self {
            enabled: true,
            shortcut: DEFAULT_INSPECTOR_SHORTCUT,
            export_shortcut: DEFAULT_EXPORT_SHORTCUT,
            panel_width: PANEL_WIDTH,
            max_nodes: 1024,
            slow_frame_us: DEFAULT_SLOW_FRAME_US,
            recent_actions: DEFAULT_RECENT_ACTIONS,
        }
    }
}

/// 绘制 Inspector 的一行。
#[derive(Clone, Debug)]
pub struct InspectorRow {
    text: String,
    selected: bool,
    focused: bool,
}

/// 后端需要绘制的单帧 Inspector 数据。
///
/// 类型刻意只包含已经格式化的只读显示文本。后端不解析业务树，也不需要知道
/// Inspector 状态机；它只在主树渲染之后调用 [`paint`]。
#[derive(Clone, Debug)]
pub struct InspectorOverlay {
    panel: Rect,
    header: String,
    summary: String,
    export_button: Rect,
    export_label: String,
    timeline_area: Rect,
    timeline: Vec<TimelineBar>,
    rows_area: Rect,
    rows: Vec<InspectorRow>,
    detail_area: Rect,
    detail: Vec<String>,
    scroll: usize,
    total_rows: usize,
}

impl InspectorOverlay {
    /// 面板矩形（逻辑像素）。
    pub fn panel(&self) -> Rect {
        self.panel
    }

    /// 当前可见行数。
    pub fn visible_rows(&self) -> usize {
        self.rows.len()
    }

    /// 当前滚动位置。
    pub fn scroll(&self) -> usize {
        self.scroll
    }

    /// 导出的总节点数。
    pub fn total_rows(&self) -> usize {
        self.total_rows
    }
}

/// 关键阶段的只读三态摘要。
///
/// 缺失阶段绝不折叠成 `0us`：`Unavailable` 与 `NotApplicable` 分别保留，
/// overlay 用 `unavailable` / `n/a` 展示。
#[derive(Clone, Copy, Debug)]
pub(crate) struct TimelineStages {
    pub(crate) event: Stage,
    pub(crate) layout: Stage,
    pub(crate) command: Stage,
    pub(crate) present: Stage,
    pub(crate) present_source: StageId,
    pub(crate) total: Stage,
}

impl TimelineStages {
    fn unavailable(reason: &'static str) -> Self {
        Self {
            event: Stage::Unavailable(reason),
            layout: Stage::Unavailable(reason),
            command: Stage::Unavailable(reason),
            present: Stage::Unavailable(reason),
            present_source: StageId::PresentBlocking,
            total: Stage::Unavailable(reason),
        }
    }

    /// 从 `RenderStats::stage()` 取三态，不用 `StageTimes::get().unwrap_or(0)`。
    pub(crate) fn from_render_stats(stats: Option<&RenderStats>) -> Self {
        let Some(stats) = stats else {
            return Self::unavailable("统计未启用");
        };
        let present_blocking = stats.stage(StageId::PresentBlocking);
        let upload = stats.stage(StageId::Upload);
        let (present, present_source) = match (present_blocking, upload) {
            (Stage::Measured(_), _) => (present_blocking, StageId::PresentBlocking),
            (_, Stage::Measured(_)) => (upload, StageId::Upload),
            (Stage::NotApplicable, _) => (upload, StageId::Upload),
            _ => (present_blocking, StageId::PresentBlocking),
        };
        Self {
            event: stats.stage(StageId::EventDispatch),
            layout: stats.stage(StageId::Layout),
            command: stats.stage(StageId::CommandGen),
            present,
            present_source,
            total: stats.stage(StageId::TotalFrame),
        }
    }
}

impl Default for TimelineStages {
    fn default() -> Self {
        Self::unavailable("统计未启用")
    }
}

/// 最近 action 的脱敏摘要。字段刻意不包含 target、args、label/value/description。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TimelineAction {
    pub(crate) sequence: u64,
    pub(crate) category: &'static str,
    pub(crate) action_name: Option<String>,
    pub(crate) focus_changed: bool,
    pub(crate) command_count: usize,
}

/// 上一帧的摘要，供下一帧 Inspector 显示。
#[derive(Clone, Debug, Default)]
pub(crate) struct InspectorFrameInfo {
    pub(crate) frame_id: u64,
    pub(crate) elapsed_us: u64,
    pub(crate) backend: Option<String>,
    pub(crate) had_work: bool,
    pub(crate) need_layout: bool,
    pub(crate) presented: bool,
    pub(crate) stages: TimelineStages,
    pub(crate) actions: Vec<TimelineAction>,
}

#[derive(Clone, Debug)]
struct TimelineSample {
    frame_id: u64,
    elapsed_us: u64,
    had_work: bool,
    need_layout: bool,
    presented: bool,
    stages: TimelineStages,
    actions: Vec<TimelineAction>,
}

#[derive(Clone, Debug)]
struct TimelineBar {
    elapsed_us: u64,
    had_work: bool,
    presented: bool,
    slow: bool,
}

/// Inspector 控制器：快捷键、选择、滚动与显示数据生成。
pub struct Inspector {
    options: InspectorOptions,
    open: bool,
    selected: Option<String>,
    selected_index: usize,
    scroll: usize,
    last_hit: Option<String>,
    nodes: Vec<DebugInspectNode>,
    timeline: VecDeque<TimelineSample>,
    export_requested: bool,
    export_feedback: u8,
    pending_shortcut_keyups: [Option<Key>; 2],
}

impl Inspector {
    /// 从选项创建关闭状态的控制器。
    pub fn new(options: InspectorOptions) -> Self {
        Self {
            options,
            open: false,
            selected: None,
            selected_index: 0,
            scroll: 0,
            last_hit: None,
            nodes: Vec::new(),
            timeline: VecDeque::with_capacity(TIMELINE_CAPACITY),
            export_requested: false,
            export_feedback: 0,
            pending_shortcut_keyups: [None; 2],
        }
    }

    /// 当前是否打开。
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub(crate) fn recent_action_limit(&self) -> usize {
        self.options.recent_actions
    }

    /// 取走一次“导出诊断包”请求。
    ///
    /// `true` 表示本帧按下了导出快捷键。runtime 会把它转成 probe 请求，
    /// 在帧末生成脱敏包；调用方不需要自己序列化树。
    pub fn take_export_request(&mut self) -> bool {
        std::mem::take(&mut self.export_requested)
    }

    fn remember_shortcut_keyup(&mut self, key: Key) {
        if self.pending_shortcut_keyups.contains(&Some(key)) {
            return;
        }
        if let Some(slot) = self
            .pending_shortcut_keyups
            .iter_mut()
            .find(|slot| slot.is_none())
        {
            *slot = Some(key);
        }
    }

    fn consume_shortcut_keyup(&mut self, raw: &RawEvent) -> bool {
        let RawEvent::KeyUp { key, .. } = raw else {
            return false;
        };
        let Some(slot) = self
            .pending_shortcut_keyups
            .iter_mut()
            .find(|slot| **slot == Some(*key))
        else {
            return false;
        };
        *slot = None;
        true
    }

    fn has_pending_shortcut_keyup(&self) -> bool {
        self.pending_shortcut_keyups
            .iter()
            .any(|slot| slot.is_some())
    }

    /// 处理快捷键与 Inspector 打开期间的输入。
    ///
    /// 返回 `true` 表示 Inspector 状态或选择发生变化，调用方应整窗重绘。
    /// 打开时除关闭、会话结束、尺寸变化和光标提示外，输入都由 Inspector 消费，
    /// 不会泄漏给业务树；关闭时只拦截快捷键本身。
    pub fn handle_events(
        &mut self,
        raws: &mut Vec<RawEvent>,
        tree: &mut UiTree,
        viewport: (u32, u32),
    ) -> bool {
        if !self.options.enabled {
            return false;
        }
        // 关闭态无 Inspector 开关/导出键时原样放行：不建 kept、不碰树。
        if !self.open
            && !self.has_pending_shortcut_keyup()
            && !raws.iter().any(|raw| {
                is_bound_key(raw, self.options.shortcut)
                    || is_bound_key(raw, self.options.export_shortcut)
            })
        {
            return false;
        }
        let viewport = viewport_size(viewport);
        let panel = panel_rect(viewport, self.options.panel_width);
        let mut changed = false;
        let mut kept = Vec::with_capacity(raws.len());

        for mut raw in raws.drain(..) {
            if self.consume_shortcut_keyup(&raw) {
                continue;
            }
            let toggle = is_bound_key(&raw, self.options.shortcut);
            if toggle {
                self.open = !self.open;
                self.last_hit = None;
                if self.open {
                    self.timeline.clear();
                    self.refresh_nodes(tree);
                    self.ensure_selection(tree);
                } else {
                    self.reset_closed();
                }
                self.remember_shortcut_keyup(self.options.shortcut);
                changed = true;
                continue;
            }

            if !self.open {
                kept.push(raw);
                continue;
            }

            match &mut raw {
                RawEvent::Close => {
                    self.reset_closed();
                    changed = true;
                    kept.push(raw);
                }
                RawEvent::SessionEnd { .. } => {
                    self.reset_closed();
                    changed = true;
                    kept.push(raw);
                }
                // 生命周期是宿主协议的一部分，不是给 Inspector 的交互输入；
                // 开着面板时也必须透传，否则窗口失活/挂起通知会被审计层吞掉。
                RawEvent::Lifecycle { .. } => kept.push(raw),
                RawEvent::Window { .. } => kept.push(raw),
                RawEvent::Resize { .. } => kept.push(raw),
                RawEvent::SetCursor { .. } => kept.push(raw),
                RawEvent::MouseDown {
                    x,
                    y,
                    button: crate::MouseButton::Left,
                    ..
                }
                | RawEvent::PointerDown {
                    x,
                    y,
                    button: crate::MouseButton::Left,
                    ..
                } => {
                    let pos = Pos::new(*x, *y);
                    if panel.contains(pos) {
                        if export_button_rect(panel).contains(pos) {
                            self.request_export();
                            changed = true;
                        } else if let Some(index) = row_at(panel, viewport, self.scroll, pos) {
                            self.select_index(index);
                            changed = true;
                        }
                    } else if let Some(id) = tree.hit_test(pos) {
                        self.last_hit = Some(id.clone());
                        self.select_id(&id);
                        changed = true;
                    }
                }
                RawEvent::Wheel { x, y, delta, .. } => {
                    if panel.contains(Pos::new(*x, *y)) {
                        if *delta > 0.0 {
                            self.scroll = self.scroll.saturating_sub(1);
                        } else if *delta < 0.0 {
                            self.scroll = self.scroll.saturating_add(1);
                        }
                        changed = true;
                    }
                }
                RawEvent::KeyDown { key, repeat, .. } => {
                    if !*repeat && *key == self.options.export_shortcut {
                        self.remember_shortcut_keyup(self.options.export_shortcut);
                        self.request_export();
                        changed = true;
                        continue;
                    }
                    if !*repeat || !key.is_repeatable() {
                        if *key == Key::Escape {
                            self.reset_closed();
                            changed = true;
                            continue;
                        }
                        changed |= self.move_selection(*key, panel, viewport);
                    }
                }
                RawEvent::SystemKeyDown { key, .. } => {
                    if *key == self.options.export_shortcut {
                        self.remember_shortcut_keyup(self.options.export_shortcut);
                        self.request_export();
                        changed = true;
                        continue;
                    }
                    if *key == Key::Escape {
                        self.reset_closed();
                        changed = true;
                        continue;
                    }
                    changed |= self.move_selection(*key, panel, viewport);
                }
                _ => {}
            }
        }

        *raws = kept;
        changed
    }

    /// 根据当前树生成一帧 overlay；关闭时返回 `None` 且不做遍历。
    pub(crate) fn prepare_overlay(
        &mut self,
        tree: &UiTree,
        viewport: (u32, u32),
        frame: &InspectorFrameInfo,
    ) -> Option<InspectorOverlay> {
        if !self.open || !self.options.enabled {
            return None;
        }
        let reset_frame;
        let frame = if self.timeline.is_empty() {
            // 重新打开时 runtime 仍持有上一次会话的最后一帧；时间线已清空时
            // 不把旧帧摘要带回来，避免关闭后状态“残留”。
            reset_frame = InspectorFrameInfo::default();
            &reset_frame
        } else {
            frame
        };
        let viewport = viewport_size(viewport);
        let panel = panel_rect(viewport, self.options.panel_width);
        self.refresh_nodes(tree);
        self.ensure_selection_with_focus(tree.focus());
        self.clamp_scroll(panel, viewport);

        let timeline_area = timeline_area(panel);
        let timeline = self
            .timeline
            .iter()
            .map(|sample| TimelineBar {
                elapsed_us: sample.elapsed_us,
                had_work: sample.had_work,
                presented: sample.presented,
                slow: sample.elapsed_us > self.options.slow_frame_us,
            })
            .collect();
        let rows_area = rows_area(panel);
        let visible = visible_rows(rows_area);
        let start = self.scroll.min(self.nodes.len());
        let end = self.nodes.len().min(start.saturating_add(visible));
        let mut rows = Vec::with_capacity(end.saturating_sub(start));
        for (index, node) in self.nodes.iter().enumerate().take(end).skip(start) {
            let marker = match (&node.origin, node.focused, node.focusable) {
                (DebugNodeOrigin::Popup { .. }, true, _) => "◆",
                (DebugNodeOrigin::Popup { .. }, _, _) => "◇",
                (DebugNodeOrigin::Main, true, _) => "◆",
                (DebugNodeOrigin::Main, _, true) => "▸",
                (DebugNodeOrigin::Main, _, false) => "·",
            };
            let indent = "  ".repeat(node.depth.min(24) as usize);
            let flag = if !node.open {
                " closed"
            } else if !node.sensitive && node.visible_rect.is_empty() {
                " clipped"
            } else {
                ""
            };
            let label = if node.label.is_empty() {
                String::new()
            } else {
                format!("  {}", truncate(&node.label, 42))
            };
            rows.push(InspectorRow {
                text: format!("{indent}{marker} {} [{}]{label}{flag}", node.id, node.role),
                selected: index == self.selected_index,
                focused: node.focused,
            });
        }

        let detail_area = detail_area(panel);
        let detail = self.detail_lines(tree, frame, viewport);
        let shortcuts = tree.shortcuts().len();
        let conflicts = tree.shortcut_conflicts().len();
        let binding_status = if conflicts == 0 {
            format!("{shortcuts} shortcuts")
        } else {
            format!(
                "{shortcuts} shortcuts, {conflicts} conflict{}",
                if conflicts == 1 { "" } else { "s" }
            )
        };
        let header = format!(
            "Y901 Inspector   {} toggle / {} export / Esc close   {binding_status}",
            key_name(self.options.shortcut),
            key_name(self.options.export_shortcut)
        );
        let export_button = export_button_rect(panel);
        let export_label = if self.export_feedback > 0 {
            self.export_feedback = self.export_feedback.saturating_sub(1);
            "Export requested"
        } else {
            "Export JSON"
        }
        .to_string();
        let summary = self.summary_line(frame, viewport);
        Some(InspectorOverlay {
            panel,
            header,
            summary,
            export_button,
            export_label,
            timeline_area,
            timeline,
            rows_area,
            rows,
            detail_area,
            detail,
            scroll: self.scroll,
            total_rows: self.nodes.len(),
        })
    }

    /// 记录一帧摘要。只在打开时保留环形时间线，关闭后不再增长。
    pub(crate) fn observe_frame(&mut self, frame: InspectorFrameInfo) {
        if !self.open {
            return;
        }
        if self.timeline.len() == TIMELINE_CAPACITY {
            self.timeline.pop_front();
        }
        self.timeline.push_back(TimelineSample {
            frame_id: frame.frame_id,
            elapsed_us: frame.elapsed_us,
            had_work: frame.had_work,
            need_layout: frame.need_layout,
            presented: frame.presented,
            stages: frame.stages,
            actions: frame.actions,
        });
    }

    fn request_export(&mut self) {
        self.export_requested = true;
        self.export_feedback = EXPORT_FEEDBACK_FRAMES;
    }

    /// 回到关闭态并释放本窗口内的时间线/节点/临时 trace。
    ///
    /// 调用方仍负责把触发关闭的原始事件交给业务循环。
    fn reset_closed(&mut self) {
        self.open = false;
        self.last_hit = None;
        self.timeline.clear();
        self.nodes.clear();
        self.export_requested = false;
        self.export_feedback = 0;
    }

    fn refresh_nodes(&mut self, tree: &UiTree) {
        self.nodes = tree.debug_inspect_nodes(self.options.max_nodes);
    }

    fn ensure_selection(&mut self, tree: &UiTree) {
        self.ensure_selection_with_focus(tree.focus());
    }

    fn ensure_selection_with_focus(&mut self, focus: Option<&str>) {
        if self.nodes.is_empty() {
            self.selected = None;
            self.selected_index = 0;
            self.scroll = 0;
            return;
        }
        if let Some(selected) = self.selected.as_deref() {
            if let Some(index) = self.nodes.iter().position(|node| node.id == selected) {
                self.selected_index = index;
                return;
            }
        }
        if let Some(focus) = focus {
            if let Some(index) = self.nodes.iter().position(|node| node.id == focus) {
                self.selected = Some(self.nodes[index].id.clone());
                self.selected_index = index;
                return;
            }
        }
        self.selected = Some(self.nodes[0].id.clone());
        self.selected_index = 0;
    }

    fn select_index(&mut self, index: usize) {
        if self.nodes.is_empty() {
            return;
        }
        self.selected_index = index.min(self.nodes.len() - 1);
        self.selected = Some(self.nodes[self.selected_index].id.clone());
    }

    fn select_id(&mut self, id: &str) {
        if let Some(index) = self.nodes.iter().position(|node| node.id == id) {
            self.selected_index = index;
            self.selected = Some(id.to_string());
        }
    }

    fn move_selection(&mut self, key: Key, panel: Rect, viewport: Size) -> bool {
        if self.nodes.is_empty() {
            return false;
        }
        let visible = visible_rows(rows_area(panel));
        let before = self.selected_index;
        match key {
            Key::Up => self.selected_index = self.selected_index.saturating_sub(1),
            Key::Down => self.selected_index = (self.selected_index + 1).min(self.nodes.len() - 1),
            Key::PageUp => self.selected_index = self.selected_index.saturating_sub(visible),
            Key::PageDown => {
                self.selected_index = (self.selected_index + visible).min(self.nodes.len() - 1)
            }
            Key::Home => self.selected_index = 0,
            Key::End => self.selected_index = self.nodes.len() - 1,
            _ => return false,
        }
        if self.selected_index != before {
            self.selected = Some(self.nodes[self.selected_index].id.clone());
            self.ensure_selected_visible(panel, viewport);
            true
        } else {
            false
        }
    }

    fn ensure_selected_visible(&mut self, panel: Rect, viewport: Size) {
        let visible = visible_rows(rows_area(panel));
        if self.selected_index < self.scroll {
            self.scroll = self.selected_index;
        } else if self.selected_index >= self.scroll.saturating_add(visible) {
            self.scroll = self
                .selected_index
                .saturating_sub(visible.saturating_sub(1));
        }
        self.clamp_scroll(panel, viewport);
    }

    fn clamp_scroll(&mut self, panel: Rect, viewport: Size) {
        let visible = visible_rows(rows_area(panel));
        let max = self.nodes.len().saturating_sub(visible);
        self.scroll = self.scroll.min(max);
        let _ = viewport;
    }

    fn summary_line(&self, frame: &InspectorFrameInfo, viewport: Size) -> String {
        let elapsed_ms = frame.elapsed_us as f64 / 1_000.0;
        let backend = frame.backend.as_deref().unwrap_or("unknown");
        let p = self.percentiles();
        let timeline = match p {
            Some(p) => format!(
                "timeline p50 {:.2}ms p95 {:.2}ms p99 {:.2}ms max {:.2}ms slowest #{} slow {}/{} (>{}us)",
                p.p50 as f64 / 1_000.0,
                p.p95 as f64 / 1_000.0,
                p.p99 as f64 / 1_000.0,
                p.max as f64 / 1_000.0,
                p.slowest_frame,
                p.slow_frames,
                p.samples,
                self.options.slow_frame_us
            ),
            None => "timeline collecting".to_string(),
        };
        format!(
            "frame {} {:.2}ms {backend}  {:.0}x{:.0}  layout={} present={}  {timeline}",
            frame.frame_id, elapsed_ms, viewport.w, viewport.h, frame.need_layout, frame.presented
        )
    }

    fn detail_lines(
        &self,
        tree: &UiTree,
        frame: &InspectorFrameInfo,
        viewport: Size,
    ) -> Vec<String> {
        let mut lines = Vec::with_capacity(9);
        let dirty = tree.dirty();
        let dirty_text = if dirty.is_full() {
            "full".to_string()
        } else {
            format!("{} rects", dirty.rects().len())
        };
        lines.push(format!(
            "nodes {}   dirty {dirty_text}   focus {}",
            self.nodes.len(),
            tree.focus().unwrap_or("<none>")
        ));
        if let Some(node) = self.selected_node() {
            lines.push(format!(
                "{} [{}]  rect {:.0},{:.0} {:.0}x{:.0}",
                truncate(&node.id, 90),
                node.role,
                node.rect.x,
                node.rect.y,
                node.rect.w,
                node.rect.h
            ));
            let clip = node
                .clip
                .map(|clip| format!("{:.0},{:.0} {:.0}x{:.0}", clip.x, clip.y, clip.w, clip.h))
                .unwrap_or_else(|| "<none>".to_string());
            lines.push(format!(
                "visible {:.0},{:.0} {:.0}x{:.0}  clip {clip}",
                node.visible_rect.x, node.visible_rect.y, node.visible_rect.w, node.visible_rect.h
            ));
            if let Some(chain) = self.parent_chain(&node.id) {
                lines.push(format!("parent chain  {}", truncate(&chain, 180)));
            }
            if let Some(focus) = tree.focus() {
                let chain = self
                    .parent_chain(focus)
                    .unwrap_or_else(|| focus.to_string());
                lines.push(format!("focus chain   {}", truncate(&chain, 180)));
            }
            if let Some(hit) = self.last_hit.as_deref() {
                let chain = self.parent_chain(hit).unwrap_or_else(|| hit.to_string());
                lines.push(format!("hit chain     {}", truncate(&chain, 180)));
            }
            lines.push(format!(
                "origin {}   focusable {}   sensitive {}",
                origin_name(&node.origin),
                node.focusable,
                node.sensitive
            ));
        } else {
            lines.push("no selectable node".to_string());
        }
        lines.push(format!("frame {} {}us", frame.frame_id, frame.elapsed_us));
        let timeline_sample = self.timeline.back();
        let stages = timeline_sample.map_or(frame.stages, |sample| sample.stages);
        let actions = timeline_sample
            .map(|sample| sample.actions.as_slice())
            .unwrap_or(frame.actions.as_slice());
        lines.push(format!("stages {}", stages_line(&stages)));
        lines.push(format!("shares {}", stage_share_line(&stages)));
        if let Some(sample) = timeline_sample {
            lines.push(format!(
                "timeline #{} work={} layout={} present={}",
                sample.frame_id, sample.had_work, sample.need_layout, sample.presented
            ));
        }
        if actions.is_empty() {
            lines.push("actions collecting".to_string());
        } else {
            for action in actions {
                lines.push(format!("action {}", action_line(action)));
            }
        }
        lines.push(format!(
            "viewport {:.0}x{:.0}  work {}  layout {}  present {}",
            viewport.w, viewport.h, frame.had_work, frame.need_layout, frame.presented
        ));
        lines.push("privacy: no input text / IME / clipboard / file paths".to_string());
        lines
    }

    fn selected_node(&self) -> Option<&DebugInspectNode> {
        self.nodes.get(self.selected_index)
    }

    fn parent_chain(&self, id: &str) -> Option<String> {
        let mut current = id;
        let mut ids = Vec::new();
        for _ in 0..64 {
            ids.push(current.to_string());
            let node = self.nodes.iter().find(|node| node.id == current)?;
            match node.parent.as_deref() {
                Some(parent) => current = parent,
                None => break,
            }
        }
        ids.reverse();
        Some(ids.join(" > "))
    }

    fn percentiles(&self) -> Option<TimelinePercentiles> {
        if self.timeline.is_empty() {
            return None;
        }
        let mut values: Vec<u64> = self
            .timeline
            .iter()
            .map(|sample| sample.elapsed_us)
            .collect();
        values.sort_unstable();
        let p = |q: f64| -> u64 {
            let index = ((values.len().saturating_sub(1)) as f64 * q).round() as usize;
            values[index.min(values.len() - 1)]
        };
        let max = *values.last().unwrap_or(&0);
        let slowest = self
            .timeline
            .iter()
            .max_by_key(|sample| sample.elapsed_us)
            .map(|sample| sample.frame_id)
            .unwrap_or(0);
        Some(TimelinePercentiles {
            p50: p(0.50),
            p95: p(0.95),
            p99: p(0.99),
            max,
            slowest_frame: slowest,
            slow_frames: self
                .timeline
                .iter()
                .filter(|sample| sample.elapsed_us > self.options.slow_frame_us)
                .count(),
            samples: self.timeline.len(),
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct TimelinePercentiles {
    p50: u64,
    p95: u64,
    p99: u64,
    max: u64,
    slowest_frame: u64,
    slow_frames: usize,
    samples: usize,
}

fn stages_line(stages: &TimelineStages) -> String {
    let present_label = match stages.present_source {
        StageId::Upload => "present(upload)",
        _ => "present",
    };
    [
        stage_text("event", stages.event),
        stage_text("layout", stages.layout),
        stage_text("command", stages.command),
        stage_text(present_label, stages.present),
        stage_text("total", stages.total),
    ]
    .join("  ")
}

fn stage_text(label: &str, stage: Stage) -> String {
    match stage {
        Stage::Measured(duration) => {
            format!("{label} {}us", duration.as_micros())
        }
        Stage::Unavailable(reason) => {
            format!("{label} unavailable ({})", truncate(reason, 40))
        }
        Stage::NotApplicable => format!("{label} n/a"),
    }
}

fn stage_share_line(stages: &TimelineStages) -> String {
    let measured = [
        ("event", stages.event),
        ("layout", stages.layout),
        ("command", stages.command),
        (
            match stages.present_source {
                StageId::Upload => "present(upload)",
                _ => "present",
            },
            stages.present,
        ),
    ];
    let denominator = stages.total.duration().or_else(|| {
        let sum = measured
            .iter()
            .filter_map(|(_, stage)| stage.duration())
            .fold(std::time::Duration::ZERO, |sum, duration| sum + duration);
        (!sum.is_zero()).then_some(sum)
    });
    let Some(denominator) = denominator else {
        return "unavailable (no measured stage)".to_string();
    };
    let total_us = denominator.as_secs_f64() * 1_000_000.0;
    let mut shares = Vec::new();
    for (label, stage) in measured {
        let Some(duration) = stage.duration() else {
            continue;
        };
        let percent = if total_us > 0.0 {
            duration.as_secs_f64() * 100.0 / denominator.as_secs_f64()
        } else {
            0.0
        };
        shares.push(format!("{label} {percent:.0}%"));
    }
    if shares.is_empty() {
        "unavailable (no measured stage)".to_string()
    } else {
        shares.join("  ")
    }
}

fn action_line(action: &TimelineAction) -> String {
    format!(
        "#{} {} {} focusChanged={} commands={}",
        action.sequence,
        action.category,
        truncate(action.action_name.as_deref().unwrap_or("-"), 40),
        action.focus_changed,
        action.command_count
    )
}

/// 将 Inspector 绘到当前 RenderCtx。
///
/// 这个函数只使用矩形、圆角、文本与裁剪四种基础能力，桌面软/GPU 路径共用。
pub fn paint(ctx: &mut dyn RenderCtx, overlay: &InspectorOverlay) {
    let panel = overlay.panel;
    if panel.is_empty() {
        return;
    }
    ctx.push_clip(panel);
    ctx.fill_round_rect(panel, Color::rgba(0.035, 0.045, 0.06, 0.94), 7.0);
    ctx.stroke_rect(panel, Color::rgba(0.35, 0.55, 0.75, 0.72), 1.0);

    let header_style = TextStyle::fg(Color::rgba(0.82, 0.92, 1.0, 1.0))
        .size(13.0)
        .bold();
    let summary_style = TextStyle::fg(Color::rgba(0.63, 0.76, 0.88, 1.0)).size(11.0);
    let row_style = TextStyle::fg(Color::rgba(0.82, 0.86, 0.91, 1.0)).size(11.0);
    let focused_style = TextStyle::fg(Color::rgba(0.42, 0.9, 0.72, 1.0)).size(11.0);
    let detail_style = TextStyle::fg(Color::rgba(0.70, 0.78, 0.86, 1.0)).size(10.0);

    let header_clip = Rect::new(
        panel.x + PANEL_PADDING,
        panel.y + 3.0,
        (overlay.export_button.x - panel.x - PANEL_PADDING - 8.0).max(1.0),
        EXPORT_BUTTON_HEIGHT + 6.0,
    );
    ctx.push_clip(header_clip);
    ctx.draw_text(
        Pos::new(panel.x + PANEL_PADDING, panel.y + 9.0),
        &overlay.header,
        &header_style,
    );
    ctx.pop_clip();
    ctx.draw_text(
        Pos::new(panel.x + PANEL_PADDING, panel.y + 31.0),
        &overlay.summary,
        &summary_style,
    );

    if !overlay.export_button.is_empty() {
        ctx.fill_round_rect(
            overlay.export_button,
            Color::rgba(0.10, 0.24, 0.36, 0.98),
            5.0,
        );
        ctx.stroke_rect(
            overlay.export_button,
            Color::rgba(0.42, 0.68, 0.94, 0.92),
            1.0,
        );
        ctx.push_clip(overlay.export_button);
        ctx.draw_text(
            Pos::new(overlay.export_button.x + 8.0, overlay.export_button.y + 5.0),
            &overlay.export_label,
            &focused_style,
        );
        ctx.pop_clip();
    }

    ctx.fill_rect(overlay.timeline_area, Color::rgba(0.045, 0.065, 0.085, 0.9));
    ctx.push_clip(overlay.timeline_area);
    if overlay.timeline.is_empty() {
        ctx.draw_text(
            Pos::new(overlay.timeline_area.x + 4.0, overlay.timeline_area.y + 8.0),
            "timeline collecting",
            &summary_style,
        );
    } else {
        let slots = overlay.timeline.len().max(1) as f32;
        let slot_width = (overlay.timeline_area.w / slots).max(1.0);
        let max_us = overlay
            .timeline
            .iter()
            .map(|bar| bar.elapsed_us)
            .max()
            .unwrap_or(1)
            .max(1) as f32;
        for (index, bar) in overlay.timeline.iter().enumerate() {
            let height = (bar.elapsed_us as f32 / max_us)
                .clamp(0.0, 1.0)
                .mul_add(overlay.timeline_area.h - 3.0, 2.0);
            let color = if bar.slow {
                Color::rgba(1.0, 0.3, 0.28, 0.98)
            } else if bar.had_work {
                Color::rgba(0.3, 0.72, 1.0, if bar.presented { 0.95 } else { 0.62 })
            } else {
                Color::rgba(0.38, 0.48, 0.58, 0.7)
            };
            ctx.fill_rect(
                Rect::new(
                    overlay.timeline_area.x + index as f32 * slot_width,
                    overlay.timeline_area.bottom() - height,
                    (slot_width - 1.0).max(1.0),
                    height,
                ),
                color,
            );
        }
    }
    ctx.pop_clip();

    let selected_fill = Color::rgba(0.16, 0.32, 0.46, 0.92);
    let focused_fill = Color::rgba(0.10, 0.24, 0.22, 0.66);
    let divider = Color::rgba(0.22, 0.30, 0.40, 0.9);
    ctx.fill_rect(
        Rect::new(
            panel.x + PANEL_PADDING,
            overlay.rows_area.y,
            panel.w - PANEL_PADDING * 2.0,
            1.0,
        ),
        divider,
    );
    ctx.push_clip(overlay.rows_area);
    for (visible_index, row) in overlay.rows.iter().enumerate() {
        let y = overlay.rows_area.y + visible_index as f32 * ROW_HEIGHT;
        if row.selected {
            ctx.fill_rect(
                Rect::new(overlay.rows_area.x, y, overlay.rows_area.w, ROW_HEIGHT),
                selected_fill,
            );
        } else if row.focused {
            ctx.fill_rect(
                Rect::new(overlay.rows_area.x, y, overlay.rows_area.w, ROW_HEIGHT),
                focused_fill,
            );
        }
        let style = if row.focused {
            &focused_style
        } else {
            &row_style
        };
        ctx.draw_text(
            Pos::new(overlay.rows_area.x + 4.0, y + 3.0),
            &row.text,
            style,
        );
    }
    ctx.pop_clip();

    if overlay.total_rows > visible_row_count(overlay.rows_area) {
        let track = Rect::new(
            panel.right() - 5.0,
            overlay.rows_area.y,
            2.0,
            overlay.rows_area.h,
        );
        ctx.fill_rect(track, Color::rgba(0.15, 0.18, 0.24, 0.8));
        let visible = visible_row_count(overlay.rows_area).max(1);
        let thumb_h =
            (track.h * visible as f32 / overlay.total_rows.max(1) as f32).clamp(18.0, track.h);
        let max_scroll = overlay.total_rows.saturating_sub(visible).max(1);
        let t = overlay.scroll.min(max_scroll) as f32 / max_scroll as f32;
        ctx.fill_rect(
            Rect::new(track.x, track.y + (track.h - thumb_h) * t, track.w, thumb_h),
            Color::rgba(0.45, 0.68, 0.9, 0.95),
        );
    }

    ctx.fill_rect(
        Rect::new(
            panel.x + PANEL_PADDING,
            overlay.detail_area.y,
            panel.w - PANEL_PADDING * 2.0,
            1.0,
        ),
        divider,
    );
    ctx.push_clip(overlay.detail_area);
    for (index, line) in overlay.detail.iter().enumerate() {
        ctx.draw_text(
            Pos::new(
                overlay.detail_area.x,
                overlay.detail_area.y + 5.0 + index as f32 * 15.0,
            ),
            &truncate(line, 170),
            &detail_style,
        );
    }
    ctx.pop_clip();
    ctx.pop_clip();
}

fn is_bound_key(raw: &RawEvent, key: Key) -> bool {
    match raw {
        RawEvent::KeyDown {
            key: pressed,
            repeat: false,
            ..
        } => *pressed == key,
        RawEvent::SystemKeyDown { key: pressed, .. } => *pressed == key,
        _ => false,
    }
}

fn viewport_size(viewport: (u32, u32)) -> Size {
    Size::new(viewport.0.max(1) as f32, viewport.1.max(1) as f32)
}

fn panel_rect(viewport: Size, requested_width: f32) -> Rect {
    let width = requested_width
        .min((viewport.w - PANEL_MARGIN * 2.0).max(1.0))
        .max(1.0);
    let height = (viewport.h - PANEL_MARGIN * 2.0).max(1.0);

    // 极小窗口没有空间放 8px 外边距时，面板必须收进视口；否则导出按钮和
    // 命中区域会跑到客户区外，视觉上也会留下一个不可见但可交互的越界矩形。
    let x = ((viewport.w - width) * 0.5).clamp(0.0, PANEL_MARGIN);
    let y = ((viewport.h - height) * 0.5).clamp(0.0, PANEL_MARGIN);
    Rect::new(x, y, width, height)
}

fn export_button_rect(panel: Rect) -> Rect {
    let width = EXPORT_BUTTON_WIDTH
        .min((panel.w - PANEL_PADDING * 2.0).max(1.0))
        .min(panel.w.max(0.0))
        .max(0.0);
    let height = EXPORT_BUTTON_HEIGHT
        .min((HEADER_HEIGHT - 6.0).max(0.0))
        .min(panel.h.max(0.0));
    let max_x = (panel.right() - width).max(panel.x);
    let max_y = (panel.bottom() - height).max(panel.y);
    let x = (panel.right() - PANEL_PADDING - width).clamp(panel.x, max_x);
    let y = (panel.y + 6.0).clamp(panel.y, max_y);
    Rect::new(x, y, width, height)
}

#[derive(Clone, Copy, Debug)]
struct InspectorAreas {
    timeline: Rect,
    rows: Rect,
    detail: Rect,
}

fn inspector_areas(panel: Rect) -> InspectorAreas {
    let content_x = (panel.x + PANEL_PADDING).min(panel.right());
    let content_w = (panel.right() - PANEL_PADDING - content_x).max(0.0);
    let header_h = HEADER_HEIGHT.min(panel.h.max(0.0));
    let header_bottom = panel.y + header_h;
    let timeline_band_h = TIMELINE_HEIGHT.min((panel.bottom() - header_bottom).max(0.0));
    let timeline_y = header_bottom;
    let timeline_h = (timeline_band_h - 4.0).max(0.0);
    let timeline = Rect::new(content_x, timeline_y, content_w, timeline_h);

    let rows_y = header_bottom + timeline_band_h;
    let desired_detail_h = (panel.h * 0.34).clamp(96.0, DETAIL_MAX_HEIGHT);
    let detail_band_y = (panel.bottom() - desired_detail_h).max(rows_y);
    let detail_band_h = (panel.bottom() - detail_band_y).max(0.0);
    let rows_bottom = (detail_band_y - PANEL_PADDING).max(rows_y);
    let rows = Rect::new(
        content_x,
        rows_y,
        (content_w - 8.0).max(0.0),
        (rows_bottom - rows_y).max(0.0),
    );
    let detail = Rect::new(
        content_x,
        detail_band_y,
        content_w,
        (detail_band_h - PANEL_PADDING).max(0.0),
    );
    InspectorAreas {
        timeline,
        rows,
        detail,
    }
}

fn rows_area(panel: Rect) -> Rect {
    inspector_areas(panel).rows
}

fn timeline_area(panel: Rect) -> Rect {
    inspector_areas(panel).timeline
}

fn detail_area(panel: Rect) -> Rect {
    inspector_areas(panel).detail
}

fn visible_rows(area: Rect) -> usize {
    ((area.h / ROW_HEIGHT).floor() as usize).max(1)
}

fn visible_row_count(area: Rect) -> usize {
    ((area.h / ROW_HEIGHT).floor() as usize).max(1)
}

fn row_at(panel: Rect, viewport: Size, scroll: usize, pos: Pos) -> Option<usize> {
    let area = rows_area(panel);
    let _ = viewport;
    if !area.contains(pos) {
        return None;
    }
    let row = ((pos.y - area.y) / ROW_HEIGHT).floor() as usize;
    (row < visible_rows(area)).then_some(scroll.saturating_add(row))
}

fn key_name(key: Key) -> String {
    match key {
        Key::Function(n) => format!("F{n}"),
        Key::Escape => "Esc".to_string(),
        Key::Char(c) => c.to_string(),
        other => format!("{other:?}"),
    }
}

fn origin_name(origin: &DebugNodeOrigin) -> String {
    match origin {
        DebugNodeOrigin::Main => "main".to_string(),
        DebugNodeOrigin::Popup { id, z_index } => format!("popup {id} z={z_index}"),
    }
}

fn truncate(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (index, ch) in text.chars().enumerate() {
        if index >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render_stats::BackendKind;
    use std::time::Duration;
    use y901_ui::{Constraints, EventCtx, EventResult, Flex, Semantics, TextMetrics, Widget};

    struct SecretNode {
        rect: Rect,
    }

    impl Widget for SecretNode {
        fn id(&self) -> &str {
            "secret"
        }

        fn focusable(&self) -> bool {
            true
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(80.0, 20.0))
        }

        fn arrange(
            &mut self,
            rect: Rect,
            _metrics: &dyn TextMetrics,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn children(&self) -> &[Box<dyn Widget>] {
            &[]
        }

        fn event(&mut self, _ctx: &mut EventCtx, _event: &y901_ui::UiEvent) -> EventResult {
            EventResult::Ignored
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn semantics(&self) -> Semantics {
            Semantics::default()
                .label("INSPECTOR_SECRET_901")
                .value("INSPECTOR_SECRET_901")
                .sensitive(true)
                .exposed(true)
        }
    }

    fn tree() -> UiTree {
        let root = Flex::column("root").push(Box::new(SecretNode { rect: Rect::ZERO }));
        UiTree::new(Box::new(root))
    }

    fn layout(tree: &mut UiTree) {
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
        tree.layout(Size::new(640.0, 480.0), &Metrics);
    }

    #[test]
    fn shortcut_toggles_and_open_inspector_consumes_business_input() {
        let mut tree = tree();
        layout(&mut tree);
        let mut inspector = Inspector::new(InspectorOptions::default());
        let mut raws = vec![RawEvent::KeyDown {
            key: Key::Function(12),
            mods: Default::default(),
            repeat: false,
        }];
        assert!(inspector.handle_events(&mut raws, &mut tree, (640, 480)));
        assert!(raws.is_empty());
        assert!(inspector.is_open());

        let mut raws = vec![RawEvent::KeyDown {
            key: DEFAULT_EXPORT_SHORTCUT,
            mods: Default::default(),
            repeat: false,
        }];
        let _ = inspector.handle_events(&mut raws, &mut tree, (640, 480));
        assert!(
            raws.is_empty(),
            "导出快捷键必须被 Inspector 消费，不得进入业务"
        );
        assert!(inspector.take_export_request());
        assert!(!inspector.take_export_request(), "导出请求只能取走一次");

        let mut raws = vec![
            RawEvent::Char { c: 'x' },
            RawEvent::MouseDown {
                x: 20.0,
                y: 20.0,
                button: crate::MouseButton::Left,
                mods: Default::default(),
            },
        ];
        let _ = inspector.handle_events(&mut raws, &mut tree, (640, 480));
        assert!(raws.is_empty(), "打开时业务不得收到文本或点击");

        let mut raws = vec![RawEvent::KeyDown {
            key: Key::Escape,
            mods: Default::default(),
            repeat: false,
        }];
        assert!(inspector.handle_events(&mut raws, &mut tree, (640, 480)));
        assert!(!inspector.is_open());
    }

    #[test]
    fn export_button_requests_bundle_without_changing_selection() {
        let mut tree = tree();
        layout(&mut tree);
        let mut inspector = Inspector::new(InspectorOptions::default());
        let mut open = vec![RawEvent::KeyDown {
            key: Key::Function(12),
            mods: Default::default(),
            repeat: false,
        }];
        assert!(inspector.handle_events(&mut open, &mut tree, (640, 480)));
        let overlay = inspector
            .prepare_overlay(&tree, (640, 480), &InspectorFrameInfo::default())
            .expect("overlay");
        let selected = inspector.selected.clone();
        let button = overlay.export_button;
        assert!(overlay.panel.contains(Pos::new(button.x, button.y)));
        assert!(button.right() <= overlay.panel.right());
        assert_eq!(overlay.export_label, "Export JSON");

        let mut click = vec![RawEvent::MouseDown {
            x: button.x + button.w * 0.5,
            y: button.y + button.h * 0.5,
            button: crate::MouseButton::Left,
            mods: Default::default(),
        }];
        assert!(inspector.handle_events(&mut click, &mut tree, (640, 480)));
        assert!(click.is_empty(), "导出按钮点击不得泄漏给业务树");
        assert_eq!(inspector.selected, selected, "导出按钮不得改变节点选择");
        assert!(inspector.take_export_request());
        assert!(!inspector.take_export_request(), "导出请求只能取走一次");

        let overlay = inspector
            .prepare_overlay(&tree, (640, 480), &InspectorFrameInfo::default())
            .expect("overlay");
        assert_eq!(overlay.export_label, "Export requested");
    }

    #[test]
    fn export_button_stays_inside_narrow_panel() {
        let panel = panel_rect(Size::new(120.0, 160.0), 460.0);
        let button = export_button_rect(panel);
        assert_eq!(button.w, (panel.w - PANEL_PADDING * 2.0).max(1.0));
        assert_eq!(button.x, panel.x + PANEL_PADDING);
        assert!(button.right() <= panel.right());
        assert!(button.bottom() <= panel.y + HEADER_HEIGHT);
    }

    #[test]
    fn tiny_viewports_keep_button_and_areas_contained_and_disjoint() {
        for (width, height) in [(1u32, 1u32), (10, 10), (24, 20), (27, 30), (120, 160)] {
            let viewport = Size::new(width as f32, height as f32);
            let panel = panel_rect(viewport, 460.0);
            assert!(panel.x >= 0.0 && panel.y >= 0.0);
            assert!(panel.right() <= viewport.w + f32::EPSILON);
            assert!(panel.bottom() <= viewport.h + f32::EPSILON);

            let button = export_button_rect(panel);
            assert!(button.x >= panel.x && button.y >= panel.y);
            assert!(button.right() <= panel.right() + f32::EPSILON);
            assert!(button.bottom() <= panel.bottom() + f32::EPSILON);

            let areas = inspector_areas(panel);
            for area in [areas.timeline, areas.rows, areas.detail] {
                assert!(area.x >= panel.x && area.y >= panel.y);
                assert!(area.right() <= panel.right() + f32::EPSILON);
                assert!(area.bottom() <= panel.bottom() + f32::EPSILON);
            }
            assert!(areas.timeline.bottom() <= areas.rows.y + f32::EPSILON);
            assert!(areas.rows.bottom() <= areas.detail.y + f32::EPSILON);
        }
    }

    #[test]
    fn closing_inspector_discards_pending_export_request() {
        let mut tree = tree();
        layout(&mut tree);
        let mut inspector = Inspector::new(InspectorOptions::default());
        let mut open = vec![RawEvent::KeyDown {
            key: Key::Function(12),
            mods: Default::default(),
            repeat: false,
        }];
        assert!(inspector.handle_events(&mut open, &mut tree, (640, 480)));

        let mut export = vec![RawEvent::KeyDown {
            key: DEFAULT_EXPORT_SHORTCUT,
            mods: Default::default(),
            repeat: false,
        }];
        assert!(inspector.handle_events(&mut export, &mut tree, (640, 480)));
        assert!(inspector.export_requested);

        let mut close = vec![RawEvent::KeyDown {
            key: Key::Escape,
            mods: Default::default(),
            repeat: false,
        }];
        assert!(inspector.handle_events(&mut close, &mut tree, (640, 480)));
        assert!(!inspector.take_export_request());
    }

    #[test]
    fn f2_and_button_use_the_same_export_feedback_path() {
        let mut tree = tree();
        layout(&mut tree);
        let mut inspector = Inspector::new(InspectorOptions::default());
        let mut open = vec![RawEvent::KeyDown {
            key: Key::Function(12),
            mods: Default::default(),
            repeat: false,
        }];
        assert!(inspector.handle_events(&mut open, &mut tree, (640, 480)));

        let mut export = vec![RawEvent::KeyDown {
            key: DEFAULT_EXPORT_SHORTCUT,
            mods: Default::default(),
            repeat: false,
        }];
        assert!(inspector.handle_events(&mut export, &mut tree, (640, 480)));
        assert!(export.is_empty());
        let overlay = inspector
            .prepare_overlay(&tree, (640, 480), &InspectorFrameInfo::default())
            .expect("overlay");
        assert_eq!(overlay.export_label, "Export requested");
        assert!(inspector.take_export_request());
    }

    #[test]
    fn shortcut_keyups_are_consumed_for_toggle_and_export() {
        let mut tree = tree();
        layout(&mut tree);
        let mut inspector = Inspector::new(InspectorOptions::default());

        let mut open = vec![RawEvent::KeyDown {
            key: DEFAULT_INSPECTOR_SHORTCUT,
            mods: Default::default(),
            repeat: false,
        }];
        assert!(inspector.handle_events(&mut open, &mut tree, (640, 480)));
        assert!(open.is_empty());
        assert!(inspector.is_open());

        let mut open_keyup = vec![RawEvent::KeyUp {
            key: DEFAULT_INSPECTOR_SHORTCUT,
            mods: Default::default(),
        }];
        assert!(!inspector.handle_events(&mut open_keyup, &mut tree, (640, 480)));
        assert!(open_keyup.is_empty());

        let mut export = vec![RawEvent::KeyDown {
            key: DEFAULT_EXPORT_SHORTCUT,
            mods: Default::default(),
            repeat: false,
        }];
        assert!(inspector.handle_events(&mut export, &mut tree, (640, 480)));
        assert!(export.is_empty());
        assert!(inspector.take_export_request());

        let mut export_keyup = vec![RawEvent::KeyUp {
            key: DEFAULT_EXPORT_SHORTCUT,
            mods: Default::default(),
        }];
        assert!(!inspector.handle_events(&mut export_keyup, &mut tree, (640, 480)));
        assert!(export_keyup.is_empty());

        let mut close = vec![RawEvent::KeyDown {
            key: DEFAULT_INSPECTOR_SHORTCUT,
            mods: Default::default(),
            repeat: false,
        }];
        assert!(inspector.handle_events(&mut close, &mut tree, (640, 480)));
        assert!(close.is_empty());
        assert!(!inspector.is_open());

        let mut close_keyup = vec![RawEvent::KeyUp {
            key: DEFAULT_INSPECTOR_SHORTCUT,
            mods: Default::default(),
        }];
        assert!(!inspector.handle_events(&mut close_keyup, &mut tree, (640, 480)));
        assert!(close_keyup.is_empty());

        let mut unrelated_keyup = vec![RawEvent::KeyUp {
            key: DEFAULT_EXPORT_SHORTCUT,
            mods: Default::default(),
        }];
        assert!(!inspector.handle_events(&mut unrelated_keyup, &mut tree, (640, 480)));
        assert_eq!(
            unrelated_keyup.len(),
            1,
            "closed inspector must not swallow an unconsumed shortcut keyup"
        );
    }

    #[test]
    fn closed_inspector_passes_events_through_in_order() {
        let mut tree = tree();
        layout(&mut tree);
        let mut inspector = Inspector::new(InspectorOptions::default());
        let mut raws = vec![
            RawEvent::Char { c: 'a' },
            RawEvent::KeyDown {
                key: DEFAULT_EXPORT_SHORTCUT,
                mods: Default::default(),
                repeat: false,
            },
            RawEvent::MouseDown {
                x: 20.0,
                y: 20.0,
                button: crate::MouseButton::Left,
                mods: Default::default(),
            },
        ];

        assert!(!inspector.handle_events(&mut raws, &mut tree, (640, 480)));
        assert_eq!(raws.len(), 3);
        assert!(matches!(raws[0], RawEvent::Char { c: 'a' }));
        assert!(matches!(
            raws[1],
            RawEvent::KeyDown { key, .. } if key == DEFAULT_EXPORT_SHORTCUT
        ));
        assert!(matches!(raws[2], RawEvent::MouseDown { .. }));
        assert!(!inspector.is_open());
    }

    #[test]
    fn closed_inspector_fast_path_leaves_plain_events_untouched() {
        let mut tree = tree();
        layout(&mut tree);
        let mut inspector = Inspector::new(InspectorOptions::default());
        let mut raws = vec![
            RawEvent::Char { c: 'p' },
            RawEvent::Resize { w: 800, h: 600 },
        ];

        assert!(!inspector.handle_events(&mut raws, &mut tree, (640, 480)));
        assert_eq!(raws.len(), 2);
        assert!(matches!(raws[0], RawEvent::Char { c: 'p' }));
        assert!(matches!(raws[1], RawEvent::Resize { w: 800, h: 600 }));
        assert!(!inspector.is_open());
    }

    #[test]
    fn close_event_resets_open_inspector_without_swallowing_input() {
        let mut tree = tree();
        layout(&mut tree);
        tree.debug_set_trace_enabled(true);
        let mut inspector = Inspector::new(InspectorOptions::default());
        let mut open = vec![RawEvent::KeyDown {
            key: Key::Function(12),
            mods: Default::default(),
            repeat: false,
        }];
        assert!(inspector.handle_events(&mut open, &mut tree, (640, 480)));
        assert!(inspector.is_open());
        assert!(
            tree.debug_trace_enabled(),
            "Inspector 不得关闭外部 probe 已开启的 trace"
        );
        inspector.observe_frame(InspectorFrameInfo {
            frame_id: 1,
            elapsed_us: 10,
            ..InspectorFrameInfo::default()
        });
        assert_eq!(inspector.timeline.len(), 1);

        let mut raws = vec![RawEvent::Close, RawEvent::Char { c: 'z' }];
        assert!(inspector.handle_events(&mut raws, &mut tree, (640, 480)));
        assert!(!inspector.is_open());
        assert!(inspector.nodes.is_empty());
        assert!(inspector.timeline.is_empty());
        assert!(
            tree.debug_trace_enabled(),
            "Inspector 关闭不得覆盖外部 probe 的 trace 所有权"
        );
        assert_eq!(raws.len(), 2);
        assert!(matches!(raws[0], RawEvent::Close));
        assert!(matches!(raws[1], RawEvent::Char { c: 'z' }));
    }

    #[test]
    fn session_end_resets_open_inspector_without_swallowing_input() {
        let mut tree = tree();
        layout(&mut tree);
        let mut inspector = Inspector::new(InspectorOptions::default());
        let mut open = vec![RawEvent::KeyDown {
            key: Key::Function(12),
            mods: Default::default(),
            repeat: false,
        }];
        assert!(inspector.handle_events(&mut open, &mut tree, (640, 480)));
        assert!(inspector.is_open());
        assert!(!tree.debug_trace_enabled());

        let mut raws = vec![
            RawEvent::SessionEnd {
                info: crate::SessionEndInfo::new(true, false, false),
            },
            RawEvent::Char { c: 'q' },
        ];
        assert!(inspector.handle_events(&mut raws, &mut tree, (640, 480)));
        assert!(!inspector.is_open());
        assert!(inspector.nodes.is_empty());
        assert!(inspector.timeline.is_empty());
        assert!(!tree.debug_trace_enabled());
        assert_eq!(raws.len(), 2);
        assert!(matches!(raws[0], RawEvent::SessionEnd { .. }));
        assert!(matches!(raws[1], RawEvent::Char { c: 'q' }));
    }

    #[test]
    fn overlay_is_redacted_and_absent_while_closed() {
        let mut tree = tree();
        layout(&mut tree);
        let mut inspector = Inspector::new(InspectorOptions::default());
        assert!(inspector
            .prepare_overlay(&tree, (640, 480), &InspectorFrameInfo::default())
            .is_none());

        let mut raws = vec![RawEvent::KeyDown {
            key: Key::Function(12),
            mods: Default::default(),
            repeat: false,
        }];
        let _ = inspector.handle_events(&mut raws, &mut tree, (640, 480));
        let overlay = inspector
            .prepare_overlay(&tree, (640, 480), &InspectorFrameInfo::default())
            .expect("overlay");
        assert!(overlay.total_rows() >= 2);
        let rendered = format!("{overlay:?}");
        assert!(!rendered.contains("INSPECTOR_SECRET_901"));
        assert!(rendered.contains("<redacted>"));
    }

    #[test]
    fn selection_and_scroll_follow_keyboard() {
        let mut tree = tree();
        layout(&mut tree);
        let mut inspector = Inspector::new(InspectorOptions::default().max_nodes(32));
        let mut raws = vec![RawEvent::KeyDown {
            key: Key::Function(12),
            mods: Default::default(),
            repeat: false,
        }];
        let _ = inspector.handle_events(&mut raws, &mut tree, (640, 480));
        let mut raws = vec![RawEvent::KeyDown {
            key: Key::Down,
            mods: Default::default(),
            repeat: false,
        }];
        assert!(inspector.handle_events(&mut raws, &mut tree, (640, 480)));
        assert_eq!(inspector.selected.as_deref(), Some("secret"));
    }

    #[test]
    fn frame_timeline_is_not_retained_while_closed() {
        let mut inspector = Inspector::new(InspectorOptions::default());
        inspector.observe_frame(InspectorFrameInfo {
            frame_id: 1,
            elapsed_us: 10,
            ..InspectorFrameInfo::default()
        });
        assert!(inspector.timeline.is_empty());
    }

    #[test]
    fn reopening_empty_timeline_does_not_render_stale_frame() {
        let mut tree = tree();
        layout(&mut tree);
        let mut inspector = Inspector::new(InspectorOptions::default());
        inspector.open = true;
        let stale = InspectorFrameInfo {
            frame_id: 99,
            elapsed_us: 20_000,
            ..InspectorFrameInfo::default()
        };
        let overlay = inspector
            .prepare_overlay(&tree, (640, 480), &stale)
            .expect("overlay");
        let rendered = format!("{overlay:?}");
        assert!(!rendered.contains("frame 99"));
        assert!(!rendered.contains("20000us"));
    }

    #[test]
    fn stage_lines_keep_measured_unavailable_and_not_applicable_distinct() {
        let stages = TimelineStages {
            event: Stage::Measured(Duration::from_micros(120)),
            layout: Stage::Unavailable("本帧未经过该阶段"),
            command: Stage::NotApplicable,
            present: Stage::Measured(Duration::from_micros(30)),
            present_source: StageId::PresentBlocking,
            total: Stage::Measured(Duration::from_micros(200)),
        };
        let line = stages_line(&stages);
        assert!(line.contains("event 120us"));
        assert!(line.contains("layout unavailable"));
        assert!(line.contains("command n/a"));
        assert!(!line.contains("layout 0us"));
        assert!(!line.contains("command 0us"));

        let shares = stage_share_line(&stages);
        assert!(shares.contains("event"));
        assert!(shares.contains("present"));
        assert!(
            !shares.contains("command"),
            "阶段占比只能包含有真实 Measured 值的阶段"
        );
    }

    #[test]
    fn present_stage_falls_back_to_measured_upload() {
        let mut stats = RenderStats::new(1, BackendKind::Web);
        stats.stages.set(StageId::Upload, Duration::from_micros(33));
        let stages = TimelineStages::from_render_stats(Some(&stats));
        assert_eq!(stages.present_source, StageId::Upload);
        assert_eq!(stages.present.duration(), Some(Duration::from_micros(33)));
    }

    #[test]
    fn timeline_summary_reports_p99_slow_frames_and_slowest_frame() {
        assert_eq!(
            InspectorOptions::default().slow_frame_threshold_us(),
            DEFAULT_SLOW_FRAME_US
        );
        assert_eq!(
            InspectorOptions::default().recent_action_limit(),
            DEFAULT_RECENT_ACTIONS
        );
        let mut inspector = Inspector::new(InspectorOptions::default().slow_frame_us(50));
        inspector.open = true;
        for value in 1..=100u64 {
            inspector.observe_frame(InspectorFrameInfo {
                frame_id: value,
                elapsed_us: value,
                ..InspectorFrameInfo::default()
            });
        }
        let p = inspector.percentiles().expect("timeline percentiles");
        assert_eq!(p.p99, 99);
        assert_eq!(p.max, 100);
        assert_eq!(p.slowest_frame, 100);
        assert_eq!(p.slow_frames, 50);
        let summary =
            inspector.summary_line(&InspectorFrameInfo::default(), Size::new(640.0, 480.0));
        assert!(summary.contains("p99"));
        assert!(summary.contains("slow 50/100"));
        assert!(summary.contains("#100"));
    }

    #[test]
    fn overlay_marks_slow_frames_and_redacts_action_details() {
        let mut tree = tree();
        layout(&mut tree);
        let mut inspector = Inspector::new(InspectorOptions::default().slow_frame_us(100));
        inspector.open = true;
        inspector.observe_frame(InspectorFrameInfo {
            frame_id: 9,
            elapsed_us: 20_000,
            actions: vec![TimelineAction {
                sequence: 7,
                category: "action",
                action_name: Some("save".to_string()),
                focus_changed: true,
                command_count: 2,
            }],
            ..InspectorFrameInfo::default()
        });
        let overlay = inspector
            .prepare_overlay(&tree, (640, 480), &InspectorFrameInfo::default())
            .expect("overlay");
        assert_eq!(overlay.timeline.len(), 1);
        assert!(overlay.timeline[0].slow);
        let rendered = format!("{overlay:?}");
        assert!(rendered.contains("#7 action save focusChanged=true commands=2"));
        assert!(!rendered.contains("args"));
        assert!(!rendered.contains("INSPECTOR_SECRET_901"));
    }
}
