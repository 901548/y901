//! 窗口抽象：事件循环需要的**最小**能力集。
//!
//! 设计原则：只收两个后端**同名且语义相同**的能力。语义不同的一律不进 trait，
//! 留给后端自己实现（见各方法说明里的"语义"一条）。

use crate::{FontConfig, RawEvent, WindowState};
use y901_ui::theme::Theme;
use y901_ui::UiTree;

/// 窗口外框左上角位置，单位 DIP。
///
/// 坐标相对虚拟桌面；多显示器环境允许负值。后端按目标窗口当前 DPI
/// 换算成物理像素。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowPosition {
    x: i32,
    y: i32,
}

impl WindowPosition {
    /// 新建位置。
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }

    /// 水平坐标（DIP）。
    pub const fn x(self) -> i32 {
        self.x
    }

    /// 垂直坐标（DIP）。
    pub const fn y(self) -> i32 {
        self.y
    }
}

/// 窗口客户区尺寸，单位 DIP。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowSize {
    width: u32,
    height: u32,
}

impl WindowSize {
    /// 新建尺寸。零尺寸不合法，应在应用属性前用
    /// [`WindowAttributes::validate`] 检查。
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    /// 客户区宽度（DIP）。
    pub const fn width(self) -> u32 {
        self.width
    }

    /// 客户区高度（DIP）。
    pub const fn height(self) -> u32 {
        self.height
    }
}

/// 一次窗口属性更新。
///
/// 所有字段都是**可选增量更新**：`None` 表示保留当前值；需要移除已保存的
/// 位置/尺寸约束时使用 [`Self::clear_position`]、[`Self::clear_min_size`] 或
/// [`Self::clear_max_size`]。位置是窗口外框左上角，最小/最大尺寸与
/// [`crate::Options::width`] / [`crate::Options::height`] 一样指客户区，单位均为
/// DIP。后端使用当前窗口 DPI 转成物理像素。
///
/// `resizable = false` 表示禁止用户交互式缩放；不阻止应用通过 API 调整窗口。
/// 浏览器没有桌面窗口属性，因此 Web 后端会明确返回 unsupported。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowAttributes {
    position: Option<WindowPosition>,
    min_size: Option<WindowSize>,
    max_size: Option<WindowSize>,
    resizable: Option<bool>,
    clear_position: bool,
    clear_min_size: bool,
    clear_max_size: bool,
}

impl WindowAttributes {
    /// 空更新：所有字段均为 `None`。
    pub const fn new() -> Self {
        Self {
            position: None,
            min_size: None,
            max_size: None,
            resizable: None,
            clear_position: false,
            clear_min_size: false,
            clear_max_size: false,
        }
    }

    /// 设置外框左上角位置（DIP）。
    pub const fn with_position(mut self, x: i32, y: i32) -> Self {
        self.position = Some(WindowPosition::new(x, y));
        self.clear_position = false;
        self
    }

    /// 设置最小客户区尺寸（DIP）。
    pub const fn with_min_size(mut self, width: u32, height: u32) -> Self {
        self.min_size = Some(WindowSize::new(width, height));
        self.clear_min_size = false;
        self
    }

    /// 设置最大客户区尺寸（DIP）。
    pub const fn with_max_size(mut self, width: u32, height: u32) -> Self {
        self.max_size = Some(WindowSize::new(width, height));
        self.clear_max_size = false;
        self
    }

    /// 设置是否允许用户交互式缩放。
    pub const fn with_resizable(mut self, resizable: bool) -> Self {
        self.resizable = Some(resizable);
        self
    }

    /// 直接设置位置增量；`None` 表示本次不改。移除已保存位置请用
    /// [`Self::clear_position`]。
    pub const fn set_position(mut self, position: Option<WindowPosition>) -> Self {
        self.position = position;
        if position.is_some() {
            self.clear_position = false;
        }
        self
    }

    /// 直接设置最小尺寸增量；`None` 表示本次不改。移除约束请用
    /// [`Self::clear_min_size`]。
    pub const fn set_min_size(mut self, size: Option<WindowSize>) -> Self {
        self.min_size = size;
        if size.is_some() {
            self.clear_min_size = false;
        }
        self
    }

    /// 直接设置最大尺寸增量；`None` 表示本次不改。移除约束请用
    /// [`Self::clear_max_size`]。
    pub const fn set_max_size(mut self, size: Option<WindowSize>) -> Self {
        self.max_size = size;
        if size.is_some() {
            self.clear_max_size = false;
        }
        self
    }

    /// 直接设置缩放策略增量；`None` 表示本次不改。
    pub const fn set_resizable(mut self, resizable: Option<bool>) -> Self {
        self.resizable = resizable;
        self
    }

    /// 显式清除已保存的位置，不再应用位置值。
    ///
    /// 这与 `set_position(None)` 不同：后者表示“本次不修改”。
    pub const fn clear_position(mut self) -> Self {
        self.position = None;
        self.clear_position = true;
        self
    }

    /// 显式清除最小尺寸约束。
    pub const fn clear_min_size(mut self) -> Self {
        self.min_size = None;
        self.clear_min_size = true;
        self
    }

    /// 显式清除最大尺寸约束。
    pub const fn clear_max_size(mut self) -> Self {
        self.max_size = None;
        self.clear_max_size = true;
        self
    }

    /// 当前/增量位置。
    pub const fn position(self) -> Option<WindowPosition> {
        self.position
    }

    /// 当前/增量最小客户区尺寸。
    pub const fn min_size(self) -> Option<WindowSize> {
        self.min_size
    }

    /// 当前/增量最大客户区尺寸。
    pub const fn max_size(self) -> Option<WindowSize> {
        self.max_size
    }

    /// 当前/增量缩放策略。
    pub const fn resizable(self) -> Option<bool> {
        self.resizable
    }

    /// 本次更新是否要求清除位置。
    pub const fn clears_position(self) -> bool {
        self.clear_position
    }

    /// 本次更新是否要求清除最小尺寸。
    pub const fn clears_min_size(self) -> bool {
        self.clear_min_size
    }

    /// 本次更新是否要求清除最大尺寸。
    pub const fn clears_max_size(self) -> bool {
        self.clear_max_size
    }

    /// 是否没有任何更新。
    pub const fn is_empty(self) -> bool {
        self.position.is_none()
            && self.min_size.is_none()
            && self.max_size.is_none()
            && self.resizable.is_none()
            && !self.clear_position
            && !self.clear_min_size
            && !self.clear_max_size
    }

    /// 把一次增量更新叠加到当前属性上。
    pub const fn merged(self, update: Self) -> Self {
        Self {
            position: match update.position {
                Some(position) => Some(position),
                None if update.clear_position => None,
                None => self.position,
            },
            min_size: match update.min_size {
                Some(size) => Some(size),
                None if update.clear_min_size => None,
                None => self.min_size,
            },
            max_size: match update.max_size {
                Some(size) => Some(size),
                None if update.clear_max_size => None,
                None => self.max_size,
            },
            resizable: match update.resizable {
                Some(resizable) => Some(resizable),
                None => self.resizable,
            },
            clear_position: false,
            clear_min_size: false,
            clear_max_size: false,
        }
    }

    /// 把期望客户区尺寸夹到当前 min/max 约束内，单位保持 DIP。
    ///
    /// 未设置对应约束时保持原值；零宽高按 1 处理。调用方应先
    /// [`WindowAttributes::validate`]，否则同时存在的 min/max 仍可能非法。
    pub const fn constrain_size(self, width: u32, height: u32) -> (u32, u32) {
        let mut width = if width == 0 { 1 } else { width };
        let mut height = if height == 0 { 1 } else { height };
        if let Some(min) = self.min_size {
            width = if width < min.width { min.width } else { width };
            height = if height < min.height {
                min.height
            } else {
                height
            };
        }
        if let Some(max) = self.max_size {
            width = if width > max.width { max.width } else { width };
            height = if height > max.height {
                max.height
            } else {
                height
            };
        }
        (width, height)
    }

    /// 校验跨平台可表达的属性约束。
    ///
    /// 拒绝零尺寸，以及任一轴上的 `min_size > max_size`。位置允许负值，
    /// 因为多显示器桌面可以位于主屏左侧或上方。
    pub fn validate(self) -> Result<(), String> {
        if let Some(size) = self.min_size {
            if size.width == 0 || size.height == 0 {
                return Err("window min_size 的宽高必须大于 0".to_string());
            }
        }
        if let Some(size) = self.max_size {
            if size.width == 0 || size.height == 0 {
                return Err("window max_size 的宽高必须大于 0".to_string());
            }
        }
        if let (Some(min), Some(max)) = (self.min_size, self.max_size) {
            if min.width > max.width || min.height > max.height {
                return Err(format!(
                    "window min_size {}x{} 必须小于等于 max_size {}x{}",
                    min.width, min.height, max.width, max.height
                ));
            }
        }
        Ok(())
    }
}

/// 一次 `render` 调用的结果。
///
/// 用于让 `run_loop` 知道本帧是否真的提交了像素，
/// 而**不需要自己再查 `tree.dirty()`**——脏区判定只有一处：后端 `render` 内部。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderOutcome {
    /// 没有脏区，后端跳过了本次渲染（保留上一帧）
    Skipped,
    /// 后端渲染并提交了本帧（full 还是 partial 由后端自己定）
    Presented,
    /// 上屏失败，但错误可恢复；后端已保留/恢复脏区，并计划在 `after` 后重试。
    ///
    /// 这不是错误退出：`run_loop` 会继续运行，并按后端 `wait_events` 的
    /// 退避上限等待下一次尝试。连续失败超过后端的明确阈值后，后端才返回 `Err`。
    RetryScheduled {
        /// 距离下一次上屏尝试的最短等待时间。
        after: std::time::Duration,
    },
}

/// 一次事件循环迭代需要窗口提供的能力。
///
/// 实现者负责把平台事件循环的差异藏在自己的实现里：
///
/// - Win32 是"非阻塞 pump + 空闲时 wait_message"
/// - X11 是"带超时的 poll"
///
/// 调用方只看到 [`WindowBackend::wait_events`]。
pub trait WindowBackend {
    /// 取一批事件；`wait_ms` 是空闲时的最长等待。
    ///
    /// 返回 `None` 表示后端已不可恢复地终止（窗口已销毁 / 连接断开）。
    /// 这是**不可否决**的退出，runtime 不会调用 [`crate::Host::on_close_request`]。
    /// 返回 `Some(vec![])` 表示超时且没有事件——这不是退出。
    ///
    /// 可否决的用户关闭请求必须作为 [`crate::RawEvent::Close`] 放进返回的事件批次，
    /// 不能使用 `None`。后端如果只能在已取得事件批次后才发现强制终止，
    /// 应置位 [`WindowBackend::take_forced_close`]。
    ///
    /// **语义**：本方法可以阻塞至多 `wait_ms`。
    fn wait_events(&mut self, wait_ms: u32) -> Option<Vec<RawEvent>>;

    /// 跨线程唤醒句柄，供 debug probe 在登记快照/树查询后打断 `wait_events`。
    ///
    /// 默认 `None`：测试替身或未接入的后端可以省略；`DebugProbe` 仍会等待，
    /// 但短 timeout 可能因为平台空闲等待而假超时。真实后端应返回自己的
    /// `Waker`（Win32：`PostMessage`；X11：已有 woken 标志）。
    ///
    /// 调用方只会在 `attach()` 成功后注入一次；探测请求登记时会**在锁外**
    /// 调用 `wake()`。回调运行在登记请求的后台线程上，必须短小且不得阻塞。
    fn debug_waker(&self) -> Option<std::sync::Arc<dyn crate::Waker>> {
        None
    }

    /// 取走“不可否决的强制终止”标记。
    ///
    /// 典型来源：窗口被外部销毁、图形设备丢失、平台连接不可恢复。
    /// runtime 会先处理同批普通事件、组件命令与 `Host::idle`，但不会询问
    /// [`crate::Host::on_close_request`]，也不会再调用平台渲染钩子。
    ///
    /// 默认 `false`；旧后端仍可用 `wait_events == None` 表达同等语义。
    fn take_forced_close(&mut self) -> bool {
        false
    }

    /// 分发一个普通原始事件之后的后端钩子。
    ///
    /// Win32 用它把“控件焦点已变化”的 IME 取消动作提前到事件边界，而不是
    /// 等到同批事件全部处理完的 `after_frame`。默认空实现。
    fn after_event(&mut self, _tree: &mut UiTree) {}

    /// 判断一个带世代的 IME 原始事件是否仍然有效。
    ///
    /// 默认接受所有事件；只有能够证明世代的后端才应覆盖。`epoch == 0`
    /// 始终按无版本事件处理，供 Web/X11 等尚未接入该机制的路径使用。
    fn ime_event_is_current(&self, _epoch: u64) -> bool {
        true
    }

    /// 当前逻辑视口尺寸（客户区，单位：逻辑像素）。
    fn viewport(&self) -> (u32, u32);

    /// 当前窗口的 DPI 缩放（逻辑像素 → 物理像素）。
    ///
    /// 默认 `1.0`；真实后端应返回最近一次平台 DPI 事件的缩放值。诊断包用它
    /// 解释布局与像素坐标的差异。
    fn dpi_scale(&self) -> f32 {
        1.0
    }

    /// 重新布局：把新尺寸告知后端并让整棵树按新视口重排。
    ///
    /// **语义**：两个后端的实现不同（Win32 由窗口驱动、X11 先 resize 光栅器再 layout），
    /// 但对调用方而言都是"尺寸变了，请重排并全量重绘"。
    fn relayout(&mut self, tree: &mut UiTree);

    /// 绘制一帧（含提交到屏幕）。
    ///
    /// **语义**：Win32 内部走 D3D 脏区提交 + Present；X11 走 CPU 光栅器 + PutImage。
    /// 调用方不关心差异，只保证"返回后这一帧已经可见"。
    ///
    /// **脏区判定就在这里**：
    /// - `tree.dirty()` 为空 → 返回 [`RenderOutcome::Skipped`]，不提交。
    /// - 非空且成功 → 返回 [`RenderOutcome::Presented`]。**用 full 还是 partial 由后端自己决定**，
    ///   trait 不做统一要求（Win32 D3D 与 Win32 soft 都支持 partial，X11 走 full）。
    /// - 非空但发生可恢复上屏失败 → 返回 [`RenderOutcome::RetryScheduled`]，
    ///   保留脏区并等待下一次尝试。连续失败超过明确阈值才返回 `Err`。
    ///
    /// **调用方不得自己查 `tree.dirty()`**：两层判定会互相掩盖，
    /// 一旦两边不一致就会出现"有脏区但不画"的难查 bug。
    fn render(&mut self, tree: &mut UiTree) -> Result<RenderOutcome, String>;

    /// 运行时切换 borderless fullscreen。
    ///
    /// 默认实现为空操作（供 mock / 旧后端编译通过）。
    ///
    /// 后端实现时注意：
    /// - **Win32**：需保存/恢复窗口样式与位置
    ///   （`SetWindowLongPtrW` + `SetWindowPos(.., SWP_FRAMECHANGED)` + `MoveWindow`）
    /// - **X11**：发 EWMH `_NET_WM_STATE` ClientMessage（`data[0]` = 1 ADD / 0 REMOVE），
    ///   边框与几何由 WM 负责恢复
    fn set_fullscreen(&mut self, _on: bool) -> Result<(), String> {
        Ok(())
    }

    /// 请求操作系统把窗口切换到指定状态。
    ///
    /// - [`WindowState::Normal`]：从最小化/最大化恢复为普通窗口；
    /// - [`WindowState::Minimized`]：最小化；
    /// - [`WindowState::Maximized`]：最大化。
    ///
    /// 方法与目标状态相同时应是无副作用的成功操作。平台可能异步完成状态
    /// 转换；实现应在 API 能同步验证时确认最终状态，无法验证时也不得伪造
    /// [`crate::WindowEvent::StateChanged`]，真实转换仍由平台消息上报。
    ///
    /// 默认实现明确返回 unsupported；旧后端和测试替身无需修改。Web 单
    /// canvas 与不提供桌面窗口管理的后端应继续返回该错误。
    fn set_window_state(&mut self, _state: WindowState) -> Result<(), String> {
        Err("set_window_state: 该后端不支持运行期窗口状态切换".to_string())
    }

    /// 切换主题。失败不影响后续帧，调用方只记录日志。
    fn set_theme(&mut self, theme: Theme) -> Result<(), String>;

    /// 取走一次后端检测到的系统主题更新。
    ///
    /// 仅当窗口通过 `Options::theme_mode(ThemeMode::System)` 选择跟随系统时，
    /// 后端才应返回 `Some(theme)`；其它情况必须返回 `None`。runtime 会在每一帧
    /// 的主题阶段调用一次：
    ///
    /// - `Some(theme)`：调用 [`WindowBackend::set_theme`]，成功后
    ///   `UiTree::invalidate_all()`、在本帧布局前请求重排，并通知
    ///   `Host::on_system_theme_changed`；
    /// - 与 `Host::take_theme_request` 同帧出现时，应用显式请求优先，自动更新
    ///   被丢弃；显式请求一旦成功，runtime 会调用
    ///   [`WindowBackend::suppress_system_theme_updates`]，之后的系统更新不得
    ///   覆盖用户选择。
    ///
    /// 后端必须自行去重（与当前主题相同则返回 `None`），并且不得在这里渲染或
    /// 访问 `UiTree`。默认实现返回 `None`，旧后端与测试替身无需修改。
    fn take_system_theme_update(&mut self) -> Option<Theme> {
        None
    }

    /// 永久停用本窗口的自动系统主题跟随。
    ///
    /// runtime 在 [`crate::Host::take_theme_request`] 的显式主题成功应用后调用一次，
    /// 使“先选择系统跟随、运行期再由应用设置固定/自定义主题”不会被下一次
    /// 操作系统主题变化悄悄覆盖。实现方应清掉尚未消费的系统更新标记，并让
    /// 后续 [`WindowBackend::take_system_theme_update`] 返回 `None`。
    ///
    /// 默认空实现用于保持旧后端与测试替身兼容；实现了
    /// `take_system_theme_update` 的后端应覆盖本钩子。
    fn suppress_system_theme_updates(&mut self) {}

    /// 切换字体（可选能力）。
    ///
    /// X11 后端在启动时固定字体，返回 `Unsupported` 即可；
    /// 这是**能力可缺省**，不是语义不同。
    fn set_font(&mut self, font: &FontConfig) -> Result<(), String> {
        let _ = font;
        Err("set_font: 该后端不支持运行时切换字体".to_string())
    }

    /// 把窗口带到前台并尝试取得键盘焦点。
    ///
    /// 会话层在收到 [`crate::session::WindowRequest::Focus`] 时调用。
    /// 默认实现返回不支持；后端应只做平台允许的“请求”，不能保证窗口管理器
    /// 一定授予焦点（例如用户正在操作其他应用）。
    fn request_focus(&mut self) -> Result<(), String> {
        Err("request_focus: 该后端不支持运行期聚焦".to_string())
    }

    /// 应用一次窗口属性增量更新。
    ///
    /// `None` 字段表示保留当前值。位置/尺寸单位为 DIP，后端按当前窗口 DPI
    /// 换算。成功返回表示平台请求已提交；失败必须返回可读错误，runtime 会将
    /// 它记录为会话事件，不能 panic。默认实现明确返回 unsupported。
    fn apply_window_attributes(&mut self, _attributes: WindowAttributes) -> Result<(), String> {
        Err("apply_window_attributes: 该后端不支持运行期窗口属性".to_string())
    }

    /// **渲染之前**的后端收尾：IME 定位、字体请求、重绘请求、光标形状、快照**请求**。
    ///
    /// 这里**可以修改 `tree`**（例如 `invalidate_all()`），因为它跑在渲染之前——
    /// 修改会在本帧生效。默认空实现；平台特有的东西放这里，**不进 run_loop**。
    fn after_frame(&mut self, _tree: &mut UiTree, _host: &mut dyn crate::Host) {}

    /// **Present 之后**的钩子（快照**回读**、显示后的统计等）。
    ///
    /// 为何不合并到 `after_frame`：快照必须在**本帧已经提交**之后才能回读像素，
    /// 放到渲染前去读只会得到**上一帧**的内容。两个钩子不是冗余：
    /// `after_frame` 可以改 `tree`，`after_present` 不会改——它只读取已提交的结果。
    fn after_present(&mut self, _tree: &mut UiTree, _host: &mut dyn crate::Host) {}

    /// **空闲时也刷一次无障碍树**（默认空实现）。
    ///
    /// 为什么必须有：无障碍树是"推"给 UIA/AT-SPI 的，而我们的推送跟在**渲染**后面 ——
    /// 应用空闲不重绘时就不推送。于是**读屏器在应用空闲之后才启动时，会读到一棵空树**
    /// （实测：启动 `a11y_demo`，等它静下来，再查询 UIA，`DESCENDANTS=0`；
    /// 动一下窗口强制重绘，树立刻回来）。用户看到的现象是"读屏器说这个窗口什么都没有"。
    ///
    /// `run_loop` 在空闲帧里按固定间隔调用它（见 `A11Y_REFRESH`），后端实现只需
    /// "把当前树再推一次；没有客户端连接时这次推送是零开销"。
    fn refresh_a11y(&mut self, _tree: &mut UiTree) {}

    /// 本后端的分阶段统计**种类**；`None` = 该后端未接入统计（默认）。
    ///
    /// 为什么需要它：`render_stats::RenderStats` 构造时必须知道后端种类，
    /// 而种类决定**能力表**（哪些阶段可测、哪些不可测），能力表又是
    /// `validate()` 拒绝伪造数据的依据。runtime 无法从窗口对象猜出种类
    ///（`--force-soft` 的 Win32 与 D3D11 是同一类型），所以由后端自报。
    ///
    /// 默认 `None`：测试替身与未接入的后端无需改动。
    fn render_stats_backend(&self) -> Option<crate::render_stats::BackendKind> {
        None
    }

    /// 开关 runtime 驱动的**按需**分阶段统计采样。
    ///
    /// 与 `Y901_RENDER_STATS` 是 **OR** 关系：环境变量仍可让整进程采样；
    /// 本方法只改变当前窗口的调试覆盖位，不修改环境变量或全局 `OnceLock`。
    /// 返回 `false` 表示后端没有接入强制采样能力；runtime 会在诊断快照里
    /// 如实报告 `statsAvailable=false`，而不是伪造数据。
    ///
    /// 默认实现返回 `false`，旧后端与测试替身无需修改。
    fn set_forced_render_stats(&mut self, _enabled: bool) -> bool {
        false
    }

    /// 更新本帧 Inspector overlay（仅 `desktop-debug` 原生构建）。
    ///
    /// `None` 表示关闭；后端必须在下一次绘制时清掉旧 overlay 像素。后端只需
    /// 保存数据，并在主树渲染之后调用 [`crate::inspector::paint`]。默认空实现
    /// 让 Web、测试替身和未接线的平台无需改动即可编译。
    #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
    fn set_inspector_overlay(&mut self, _overlay: Option<crate::inspector::InspectorOverlay>) {}

    /// 取走**上一帧**的分阶段统计；`None` = 没有可用统计（默认）。
    ///
    /// 语义是"取走"：调用方每帧最多取一次，第二次调用必然得到 `None`，
    /// 因此不存在重复消费；每帧由后端重新构造，因此不存在跨帧污染。
    ///
    /// 默认实现返回 `None` —— 这是**可选能力**，已有后端与测试替身无需修改即可编译。
    fn take_render_stats(&mut self) -> Option<crate::render_stats::RenderStats> {
        None
    }
}

#[cfg(test)]
mod window_attributes_tests {
    use super::{WindowAttributes, WindowPosition, WindowSize};
    use crate::Options;

    #[test]
    fn attributes_merge_only_present_fields() {
        let base = WindowAttributes::new()
            .with_position(20, 30)
            .with_min_size(320, 200)
            .with_resizable(true);
        let update = WindowAttributes::new()
            .with_max_size(1600, 1000)
            .with_resizable(false);
        let merged = base.merged(update);
        assert_eq!(merged.position(), Some(WindowPosition::new(20, 30)));
        assert_eq!(merged.min_size(), Some(WindowSize::new(320, 200)));
        assert_eq!(merged.max_size(), Some(WindowSize::new(1600, 1000)));
        assert_eq!(merged.resizable(), Some(false));
        assert!(!merged.is_empty());
    }

    #[test]
    fn explicit_clear_is_distinct_from_none_and_consumed_by_merge() {
        let base = WindowAttributes::new()
            .with_position(20, 30)
            .with_min_size(320, 200)
            .with_max_size(800, 600);
        let clear = WindowAttributes::new()
            .clear_position()
            .clear_min_size()
            .clear_max_size();
        assert!(!clear.is_empty());
        assert!(clear.clears_position());
        assert!(clear.clears_min_size());
        assert!(clear.clears_max_size());

        let unchanged = base.merged(
            WindowAttributes::new()
                .set_position(None)
                .set_min_size(None)
                .set_max_size(None),
        );
        assert_eq!(unchanged, base, "None 仍表示本次不修改");

        let merged = base.merged(clear);
        assert_eq!(merged.position(), None);
        assert_eq!(merged.min_size(), None);
        assert_eq!(merged.max_size(), None);
        assert!(!merged.clears_position());
        assert!(!merged.clears_min_size());
        assert!(!merged.clears_max_size());
        assert!(merged.is_empty());
    }

    #[test]
    fn validation_rejects_zero_and_inverted_sizes() {
        assert!(WindowAttributes::new()
            .with_min_size(0, 200)
            .validate()
            .is_err());
        assert!(WindowAttributes::new()
            .with_max_size(800, 0)
            .validate()
            .is_err());
        let error = WindowAttributes::new()
            .with_min_size(900, 200)
            .with_max_size(800, 600)
            .validate()
            .expect_err("min > max must fail");
        assert!(error.contains("min_size"), "{error}");
        assert!(WindowAttributes::new()
            .with_position(-300, -200)
            .with_min_size(320, 200)
            .with_max_size(800, 600)
            .validate()
            .is_ok());
    }

    #[test]
    fn startup_size_is_clamped_to_min_and_max() {
        let bounded = WindowAttributes::new()
            .with_min_size(320, 200)
            .with_max_size(800, 600);
        assert_eq!(bounded.constrain_size(100, 100), (320, 200));
        assert_eq!(bounded.constrain_size(640, 480), (640, 480));
        assert_eq!(bounded.constrain_size(1200, 900), (800, 600));
        assert_eq!(WindowAttributes::new().constrain_size(0, 0), (1, 1));
    }

    #[test]
    fn options_builders_feed_startup_attributes() {
        let options = Options::new("attrs", 640, 480)
            .position(-100, 80)
            .min_size(320, 200)
            .max_size(1600, 1200)
            .resizable(false);
        let attributes = options.window_attributes();
        assert_eq!(attributes.position(), Some(WindowPosition::new(-100, 80)));
        assert_eq!(attributes.min_size(), Some(WindowSize::new(320, 200)));
        assert_eq!(attributes.max_size(), Some(WindowSize::new(1600, 1200)));
        assert_eq!(attributes.resizable(), Some(false));
        attributes.validate().expect("builder output must be valid");
    }
}
