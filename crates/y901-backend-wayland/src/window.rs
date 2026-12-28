//! Wayland 顶层窗口（实验性）。
//!
//! 只负责平台层：`xdg-shell` 生命周期、`wl_shm` 像素上屏、`wl_seat`
//! 指针/键盘输入，以及机会式的文本输入/拖放协议。UI 树与渲染仍由
//! `y901-runtime` / `y901-ui` / `SoftBackend` 承担。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use wayrs_client::global::GlobalExt;
use wayrs_client::object::Proxy;
use wayrs_client::protocol::wl_data_device_manager::DndAction;
use wayrs_client::protocol::*;
use wayrs_client::{Connection, EventCtx, IoMode};
use wayrs_protocols::cursor_shape_v1::{WpCursorShapeDeviceV1, WpCursorShapeManagerV1};
use wayrs_protocols::fractional_scale_v1::{
    wp_fractional_scale_v1, WpFractionalScaleManagerV1, WpFractionalScaleV1,
};
use wayrs_protocols::presentation_time::{
    wp_presentation, wp_presentation_feedback, WpPresentation, WpPresentationFeedback,
};
use wayrs_protocols::text_input_unstable_v3::{
    zwp_text_input_v3, ZwpTextInputManagerV3, ZwpTextInputV3,
};
use wayrs_protocols::viewporter::{WpViewport, WpViewporter};
use wayrs_protocols::xdg_shell::{
    xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base, XdgPopup, XdgPositioner,
    XdgSurface, XdgToplevel, XdgWmBase,
};

use y901_render::soft::SoftBackend;
use y901_runtime::window::{RenderOutcome, WindowBackend};
use y901_runtime::{
    Host, LifecycleEvent, Options, RawEvent, Waker, WindowAttributes, WindowEvent, WindowState,
};
use y901_ui::theme::Theme;
use y901_ui::tree::{NativePopupLayer, NativePopupStack, PopupFocusOwner, MAX_NATIVE_POPUP_LAYERS};
use y901_ui::{
    Composition, Cursor, Json, Key, MouseButton, PointerId, PointerKind, PopupHosting, Pos, Rect,
    RenderCtx, Role, Semantics, Size, TextStoreCapabilities, TextStoreDeleteRequest,
    TextStoreSnapshot, UiTree, Widget,
};

use crate::compose::{ComposeFeed, ComposeState};
use crate::cursor::{self, CursorTheme};
use crate::font::WaylandFontSystem;
use crate::keymap::{self, ModifierState, XkbKeymap};
use crate::keysym;
use crate::shm::ShmBuffer;

/// Wayland 后端能力探测摘要（诊断/测试用）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct WaylandCapabilities {
    pub(crate) compositor_version: u32,
    pub(crate) xdg_wm_base_version: u32,
    pub(crate) seat: bool,
    pub(crate) pointer: bool,
    pub(crate) keyboard: bool,
    pub(crate) touch: bool,
    pub(crate) viewporter: bool,
    pub(crate) fractional_scale: bool,
    pub(crate) presentation: bool,
    pub(crate) presentation_clock_id: Option<u32>,
    pub(crate) presentation_presented: u64,
    pub(crate) presentation_discarded: u64,
    pub(crate) presentation_last_latency_ns: Option<u64>,
    pub(crate) presentation_last_refresh_ns: Option<u32>,
    pub(crate) presentation_last_sequence: u64,
    pub(crate) presentation_last_flags: u32,
    pub(crate) text_input: bool,
    pub(crate) data_device: bool,
    pub(crate) pointer_focused: bool,
    pub(crate) keyboard_focused: bool,
    pub(crate) maximized: bool,
    pub(crate) keymap_bytes: usize,
    pub(crate) clipboard_mime_types: usize,
    pub(crate) cursor_shape_protocol: bool,
    pub(crate) cursor_shape: Option<Cursor>,
    pub(crate) frames_acknowledged: u64,
    pub(crate) configure_acks: u64,
    pub(crate) native_popups_created: u64,
    pub(crate) native_popups_active: u32,
    pub(crate) popup_configure_acks: u64,
    pub(crate) popup_frames_presented: u64,
    pub(crate) native_popup_dismissals: u64,
    pub(crate) native_popup_fallbacks: u64,
}

/// 键盘重复状态：Wayland compositor 不替客户端发重复按键。
#[derive(Clone, Copy, Debug)]
struct RepeatState {
    keycode: u32,
    next_at: Instant,
    rate_hz: i32,
}

/// 一次经校验的触摸采样（窗口物理坐标）。
#[derive(Clone, Copy, Debug, PartialEq)]
struct TouchPoint {
    pointer: PointerId,
    x: f32,
    y: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct TouchTarget {
    surface: wayrs_client::core::ObjectId,
    origin: PopupOrigin,
}

#[derive(Clone, Copy, Debug)]
struct TouchDownInput {
    surface: wayrs_client::core::ObjectId,
    raw_id: i32,
    x: f32,
    y: f32,
    scale: f32,
    mods: y901_ui::Modifiers,
    serial: u32,
}

/// 活动触摸点跟踪器。
///
/// Wayland 的 `wl_touch.id` 可能为 0；框架保留 `PointerId::MOUSE == 0`，
/// 因此触摸身份映射为 `id + 1`。非活动 ID 的 motion/up、重复 down 与非法
/// 坐标一律忽略；cancel 按原始 ID 稳定排序后逐个产出。
#[derive(Debug, Default)]
struct TouchTracker {
    active: BTreeMap<i32, (f32, f32)>,
}

impl TouchTracker {
    fn down(&mut self, raw_id: i32, x: f32, y: f32, scale: f32) -> Option<TouchPoint> {
        let pointer = touch_pointer_id(raw_id)?;
        let (x, y) = scale_touch_point(x, y, scale)?;
        if self.active.contains_key(&raw_id) {
            return None;
        }
        self.active.insert(raw_id, (x, y));
        Some(TouchPoint { pointer, x, y })
    }

    fn motion(&mut self, raw_id: i32, x: f32, y: f32, scale: f32) -> Option<TouchPoint> {
        let pointer = touch_pointer_id(raw_id)?;
        let (x, y) = scale_touch_point(x, y, scale)?;
        let position = self.active.get_mut(&raw_id)?;
        *position = (x, y);
        Some(TouchPoint { pointer, x, y })
    }

    fn up(&mut self, raw_id: i32) -> Option<TouchPoint> {
        let pointer = touch_pointer_id(raw_id)?;
        let (x, y) = self.active.remove(&raw_id)?;
        Some(TouchPoint { pointer, x, y })
    }

    fn cancel_all(&mut self) -> Vec<TouchPoint> {
        let active = std::mem::take(&mut self.active);
        active
            .into_iter()
            .filter_map(|(raw_id, (x, y))| {
                Some(TouchPoint {
                    pointer: touch_pointer_id(raw_id)?,
                    x,
                    y,
                })
            })
            .collect()
    }

    fn clear(&mut self) {
        self.active.clear();
    }
}

fn touch_pointer_id(raw_id: i32) -> Option<PointerId> {
    let raw_id = u64::try_from(raw_id).ok()?;
    Some(PointerId::new(raw_id.checked_add(1)?))
}

fn scale_touch_point(x: f32, y: f32, scale: f32) -> Option<(f32, f32)> {
    if !x.is_finite() || !y.is_finite() || !scale.is_finite() || scale < 1.0 {
        return None;
    }
    let x = x * scale;
    let y = y * scale;
    (x.is_finite() && y.is_finite()).then_some((x, y))
}

/// 一个表面在父窗口物理坐标系中的原点与局部缩放。
///
/// 主窗口的原点恒为 `(0, 0)`；原生弹层使用树内自然摆放矩形作为原点，
/// 保证主子表面的事件都投影回同一套 `UiTree` 物理坐标。compositor 可以因
/// 屏幕约束调整弹层在父窗口中的实际位置，但输入命中仍以树内布局矩形为准。
#[derive(Clone, Copy, Debug, PartialEq)]
struct PopupOrigin {
    x: f32,
    y: f32,
    scale: f32,
}

impl PopupOrigin {
    fn main(scale: f32) -> Option<Self> {
        (scale.is_finite() && scale >= 1.0).then_some(Self {
            x: 0.0,
            y: 0.0,
            scale,
        })
    }

    fn is_valid(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.scale.is_finite() && self.scale >= 1.0
    }

    fn translate(self, x: f32, y: f32) -> Option<(f32, f32)> {
        if !self.is_valid() || !x.is_finite() || !y.is_finite() {
            return None;
        }
        let x = self.x + x * self.scale;
        let y = self.y + y * self.scale;
        (x.is_finite() && y.is_finite()).then_some((x, y))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PopupConfigure {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

/// 原生弹层栈到 Wayland 表面计划的适配结果。
#[derive(Clone, Debug, PartialEq)]
enum NativePopupPlan {
    NoStack,
    NoSurface {
        generation: u64,
    },
    Modal {
        generation: u64,
    },
    Surfaces {
        generation: u64,
        layers: Vec<NativePopupLayer>,
        focus_owner: PopupFocusOwner,
        has_overlay: bool,
    },
    FailClosed {
        reason: &'static str,
    },
}

fn select_native_popup_plan(stack: Option<NativePopupStack>) -> NativePopupPlan {
    let Some(stack) = stack else {
        return NativePopupPlan::NoStack;
    };
    if stack.modal_present {
        return NativePopupPlan::Modal {
            generation: stack.generation,
        };
    }
    if stack.layers.is_empty() {
        return NativePopupPlan::NoSurface {
            generation: stack.generation,
        };
    }
    if stack.layers.len() > MAX_NATIVE_POPUP_LAYERS {
        return NativePopupPlan::FailClosed {
            reason: "原生弹层数量超过后端上限",
        };
    }

    let mut first_native = None;
    let mut seen = HashSet::new();
    for (index, layer) in stack.layers.iter().enumerate() {
        if layer.z_index != index as u32 {
            return NativePopupPlan::FailClosed {
                reason: "原生弹层 z_index 与栈下标不一致",
            };
        }
        if !seen.insert(layer.id.as_str()) {
            return NativePopupPlan::FailClosed {
                reason: "原生弹层栈出现重复 id",
            };
        }
        if layer.native {
            first_native.get_or_insert(index);
        } else if first_native.is_some() {
            return NativePopupPlan::FailClosed {
                reason: "原生弹层 native 标志不是连续后缀",
            };
        }
    }

    let Some(first_native) = first_native else {
        return NativePopupPlan::NoSurface {
            generation: stack.generation,
        };
    };
    let layers = stack.layers[first_native..].to_vec();
    NativePopupPlan::Surfaces {
        generation: stack.generation,
        layers,
        focus_owner: stack.focus_owner,
        has_overlay: first_native > 0,
    }
}

/// 已登记原生弹层 token 的表面、计划代号与 grab 发送状态。
///
/// `grab_serial` 只在 `xdg_popup.grab` 实际发送后写入，确保同一 token 永远不会
/// 被重复 grab，也能区分"没有 grab"和"已经 grab"。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PopupTokenRecord {
    generation: u64,
    surface: wayrs_client::core::ObjectId,
    grab_serial: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PopupGrabDeny {
    AlreadyMapped,
    AlreadyRequested,
    AnotherPopupGrabbing,
    GenerationMismatch,
    SurfaceMismatch,
    ModalPresent,
    OverlayPresent,
    EmptyLayers,
    TargetNotNative,
    TargetLayerMissing,
    TargetLayerMismatch,
    TargetModal,
    TargetNotFocusable,
    FocusOwnerMismatch,
    ParentMissing,
    ParentSurfaceMismatch,
    ParentNotGrabbing,
    ParentNotTopmostGrabbing,
    SeatUnavailable,
    SerialUnavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PopupGrabDecision {
    Request { serial: u32 },
    Skip(PopupGrabDeny),
}

/// 待创建弹层的直接父表面。
///
/// 主窗口是根；嵌套弹层只允许挂到同一原生栈中更早创建且仍存活的
/// `xdg_popup`，因此父弹层总是必须先于子弹层映射。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PopupGrabParent {
    Main,
    Popup {
        active: bool,
        surface_matches: bool,
        grabbing: bool,
        topmost_grabbing: bool,
    },
}

/// grab 策略的纯输入。
///
/// 任何一项不满足都必须 fail closed：不发送 grab，并保留既有无 grab 路径。
/// 协议禁止对已映射弹层补发 grab（`invalid_grab`）；需要新 grab 时必须销毁并
/// 重建弹层，再在新弹层首次映射前评估。
#[derive(Clone, Copy)]
struct PopupGrabPolicy<'a> {
    plan_generation: u64,
    token_record: Option<PopupTokenRecord>,
    target_surface: wayrs_client::core::ObjectId,
    layers: &'a [NativePopupLayer],
    target_index: usize,
    has_overlay: bool,
    modal_present: bool,
    focus_owner: &'a PopupFocusOwner,
    target_layer_id: &'a str,
    parent: PopupGrabParent,
    another_popup_grabbing: bool,
    seat_available: bool,
    serial: Option<u32>,
    mapped: bool,
}

fn decide_popup_grab(policy: PopupGrabPolicy<'_>) -> PopupGrabDecision {
    use PopupGrabDeny::*;

    if policy.mapped {
        return PopupGrabDecision::Skip(AlreadyMapped);
    }
    let Some(record) = policy.token_record else {
        return PopupGrabDecision::Skip(SurfaceMismatch);
    };
    if record.generation != policy.plan_generation {
        return PopupGrabDecision::Skip(GenerationMismatch);
    }
    if record.surface != policy.target_surface {
        return PopupGrabDecision::Skip(SurfaceMismatch);
    }
    if record.grab_serial.is_some() {
        return PopupGrabDecision::Skip(AlreadyRequested);
    }
    if policy.modal_present {
        return PopupGrabDecision::Skip(ModalPresent);
    }
    if policy.has_overlay {
        return PopupGrabDecision::Skip(OverlayPresent);
    }
    if policy.layers.is_empty() {
        return PopupGrabDecision::Skip(EmptyLayers);
    }
    let Some(layer) = policy.layers.get(policy.target_index) else {
        return PopupGrabDecision::Skip(TargetLayerMissing);
    };
    if !layer.native {
        return PopupGrabDecision::Skip(TargetNotNative);
    }
    if layer.id != policy.target_layer_id {
        return PopupGrabDecision::Skip(TargetLayerMismatch);
    }
    if layer.modal {
        return PopupGrabDecision::Skip(TargetModal);
    }
    if !layer.wants_focus {
        return PopupGrabDecision::Skip(TargetNotFocusable);
    }
    if !matches!(policy.focus_owner, PopupFocusOwner::Popup(owner) if owner == &layer.id) {
        return PopupGrabDecision::Skip(FocusOwnerMismatch);
    }
    match policy.parent {
        PopupGrabParent::Main => {
            if policy.another_popup_grabbing {
                return PopupGrabDecision::Skip(AnotherPopupGrabbing);
            }
        }
        PopupGrabParent::Popup {
            active,
            surface_matches,
            grabbing,
            topmost_grabbing,
        } => {
            if !active {
                return PopupGrabDecision::Skip(ParentMissing);
            }
            if !surface_matches {
                return PopupGrabDecision::Skip(ParentSurfaceMismatch);
            }
            if !grabbing {
                return PopupGrabDecision::Skip(ParentNotGrabbing);
            }
            if !topmost_grabbing {
                return PopupGrabDecision::Skip(ParentNotTopmostGrabbing);
            }
        }
    }
    if !policy.seat_available {
        return PopupGrabDecision::Skip(SeatUnavailable);
    }
    let Some(serial) = policy.serial else {
        return PopupGrabDecision::Skip(SerialUnavailable);
    };
    PopupGrabDecision::Request { serial }
}

/// 把纯策略结果落实到 token/serial 状态，返回应发送 grab 的 serial。
///
/// 拒绝结果不消费 serial，保留既有无 grab 路径；允许结果将窗口 serial 一次性
/// 取出并登记到 token，之后任何重复请求都无法复用该 serial。
fn apply_popup_grab_decision(
    state: &mut State,
    token: u64,
    decision: PopupGrabDecision,
) -> Option<u32> {
    let PopupGrabDecision::Request { serial } = decision else {
        return None;
    };
    state
        .consume_grab_serial_for_popup(token, serial)
        .then_some(serial)
}

#[derive(Clone, Copy)]
struct PopupGrabPlan<'a> {
    generation: u64,
    layers: &'a [NativePopupLayer],
    focus_owner: &'a PopupFocusOwner,
    has_overlay: bool,
}

fn native_popup_plan_for(tree: &mut UiTree) -> NativePopupPlan {
    let stack = tree.native_popup_stack();
    if stack.is_none()
        && tree.popup_hosting() == PopupHosting::NativeWhenClipped
        && tree
            .popups()
            .iter()
            .any(|popup| popup.widget().is_open() && !popup.rect().is_empty())
    {
        return NativePopupPlan::FailClosed {
            reason: "原生弹层栈失败闭合，但布局仍标记了原生层",
        };
    }
    select_native_popup_plan(stack)
}

/// 判断锚点是否完整落在更早一层的自然摆放矩形内。
///
/// 该几何关系是原生层唯一的父子线索：子菜单锚点来自父弹层内部控件，
/// 而顺序打开但互不包含的独立弹层仍保持为主表面兄弟，避免错误嵌套。
fn popup_anchor_within_parent(parent: &NativePopupLayer, child: &NativePopupLayer) -> bool {
    let parent_rect = parent.rect;
    let anchor = child.anchor;
    parent_rect.x.is_finite()
        && parent_rect.y.is_finite()
        && parent_rect.w.is_finite()
        && parent_rect.h.is_finite()
        && parent_rect.w > 0.0
        && parent_rect.h > 0.0
        && anchor.x.is_finite()
        && anchor.y.is_finite()
        && anchor.w.is_finite()
        && anchor.h.is_finite()
        && anchor.w >= 0.0
        && anchor.h >= 0.0
        && anchor.x >= parent_rect.x
        && anchor.y >= parent_rect.y
        && anchor.x + anchor.w <= parent_rect.x + parent_rect.w
        && anchor.y + anchor.h <= parent_rect.y + parent_rect.h
}

/// 找到每层最近的、几何上包含其锚点的更早原生层。
fn popup_parent_indices(layers: &[NativePopupLayer]) -> Vec<Option<usize>> {
    let mut parents = Vec::with_capacity(layers.len());
    for index in 0..layers.len() {
        let parent =
            layers[..index]
                .iter()
                .enumerate()
                .rev()
                .find_map(|(parent_index, candidate)| {
                    popup_anchor_within_parent(candidate, &layers[index]).then_some(parent_index)
                });
        parents.push(parent);
    }
    parents
}

/// 把栈内自然矩形换算为相对直接父表面的 positioner 几何。
///
/// 父弹层的逻辑尺寸来自它自己的计划结果，而不是主窗口尺寸；这样嵌套
/// positioner 的 `parent_size`、锚点夹取和约束调整都落在正确坐标系。
fn plan_popup_stack_geometry(
    layers: &[NativePopupLayer],
    main_logical: (u32, u32),
    scale: f32,
) -> Result<(Vec<Option<usize>>, Vec<PopupPlacement>), String> {
    let parents = popup_parent_indices(layers);
    let mut placements: Vec<PopupPlacement> = Vec::with_capacity(layers.len());
    for (index, layer) in layers.iter().enumerate() {
        let (rect, anchor, parent_logical) = match parents[index] {
            None => (layer.rect, layer.anchor, main_logical),
            Some(parent_index) => {
                let parent_layer = layers
                    .get(parent_index)
                    .ok_or_else(|| "Wayland 弹层父索引无效".to_string())?;
                let parent_placement = placements
                    .get(parent_index)
                    .ok_or_else(|| "Wayland 父弹层几何尚未计算".to_string())?;
                let parent_rect = parent_layer.rect;
                (
                    Rect::new(
                        layer.rect.x - parent_rect.x,
                        layer.rect.y - parent_rect.y,
                        layer.rect.w,
                        layer.rect.h,
                    ),
                    Rect::new(
                        layer.anchor.x - parent_rect.x,
                        layer.anchor.y - parent_rect.y,
                        layer.anchor.w,
                        layer.anchor.h,
                    ),
                    (
                        parent_placement.logical_width,
                        parent_placement.logical_height,
                    ),
                )
            }
        };
        placements.push(plan_popup_geometry(rect, anchor, parent_logical, scale)?);
    }
    Ok((parents, placements))
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct PopupPlacement {
    logical_width: u32,
    logical_height: u32,
    physical_width: u32,
    physical_height: u32,
    anchor_rect: (i32, i32, i32, i32),
    anchor: xdg_positioner::Anchor,
    gravity: xdg_positioner::Gravity,
    constraint_adjustment: xdg_positioner::ConstraintAdjustment,
    offset: (i32, i32),
}

fn round_to_i32(value: f64, label: &str) -> Result<i32, String> {
    if !value.is_finite() || value < i32::MIN as f64 || value > i32::MAX as f64 {
        return Err(format!("Wayland 弹层{label}超出协议整数范围"));
    }
    Ok(value.round() as i32)
}

fn clamp_anchor_axis(
    start: f64,
    size: f64,
    parent: i32,
    label: &str,
) -> Result<(i32, i32), String> {
    let parent_f = parent as f64;
    if !start.is_finite() || !size.is_finite() || size < 0.0 || parent <= 0 {
        return Err(format!("Wayland 弹层{label}无效"));
    }
    if size == 0.0 {
        if start < 0.0 || start > parent_f {
            return Err(format!("Wayland 弹层{label}不在父窗口范围内"));
        }
        let mut first = round_to_i32(start, label)?;
        first = first.clamp(0, parent - 1);
        return Ok((first, 1));
    }
    let end = start + size;
    if !end.is_finite() || end <= 0.0 || start >= parent_f {
        return Err(format!("Wayland 弹层{label}不在父窗口范围内"));
    }
    let clamped_start = start.clamp(0.0, parent_f);
    let clamped_end = end.clamp(0.0, parent_f);
    let mut first = round_to_i32(clamped_start, label)?;
    let mut last = round_to_i32(clamped_end, label)?;
    if last <= first {
        last = first.saturating_add(1).min(parent);
    }
    first = first.clamp(0, parent - 1);
    last = last.clamp(first + 1, parent);
    Ok((first, last - first))
}

fn plan_popup_geometry(
    rect: Rect,
    anchor: Rect,
    parent_logical: (u32, u32),
    scale: f32,
) -> Result<PopupPlacement, String> {
    if !scale.is_finite() || scale < 1.0 {
        return Err("Wayland 弹层缩放无效".to_string());
    }
    if parent_logical.0 == 0
        || parent_logical.1 == 0
        || parent_logical.0 > i32::MAX as u32
        || parent_logical.1 > i32::MAX as u32
    {
        return Err("Wayland 弹层父窗口逻辑尺寸无效".to_string());
    }
    if !rect.x.is_finite() || !rect.y.is_finite() || !rect.w.is_finite() || !rect.h.is_finite() {
        return Err("Wayland 弹层矩形不是有限值".to_string());
    }
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return Err("Wayland 弹层矩形尺寸为空".to_string());
    }
    if !anchor.x.is_finite()
        || !anchor.y.is_finite()
        || !anchor.w.is_finite()
        || !anchor.h.is_finite()
        || anchor.w < 0.0
        || anchor.h < 0.0
    {
        return Err("Wayland 弹层锚点矩形无效".to_string());
    }

    let scale_f64 = scale as f64;
    let logical_width_f = ((rect.w as f64) / scale_f64).ceil();
    let logical_height_f = ((rect.h as f64) / scale_f64).ceil();
    if !logical_width_f.is_finite()
        || !logical_height_f.is_finite()
        || logical_width_f <= 0.0
        || logical_height_f <= 0.0
        || logical_width_f > u32::MAX as f64
        || logical_height_f > u32::MAX as f64
    {
        return Err("Wayland 弹层逻辑尺寸无效".to_string());
    }
    let logical_width = (logical_width_f as u32).max(1);
    let logical_height = (logical_height_f as u32).max(1);
    let (physical_width, physical_height) =
        physical_dimensions(logical_width, logical_height, scale)?;

    let parent_width = parent_logical.0 as i32;
    let parent_height = parent_logical.1 as i32;
    let (ax, aw) = clamp_anchor_axis(
        anchor.x as f64 / scale_f64,
        anchor.w as f64 / scale_f64,
        parent_width,
        " anchor x ",
    )?;
    let (ay, ah) = clamp_anchor_axis(
        anchor.y as f64 / scale_f64,
        anchor.h as f64 / scale_f64,
        parent_height,
        " anchor y ",
    )?;

    let px = round_to_i32(rect.x as f64 / scale_f64, " x ")?;
    let py = round_to_i32(rect.y as f64 / scale_f64, " y ")?;
    let px_i = px as i64;
    let py_i = py as i64;
    let lw = logical_width as i64;
    let lh = logical_height as i64;
    let ax_i = ax as i64;
    let ay_i = ay as i64;
    let aw_i = aw as i64;
    let ah_i = ah as i64;

    let below = if py_i >= ay_i + ah_i {
        true
    } else if py_i + lh <= ay_i {
        false
    } else {
        py_i * 2 + lh >= ay_i * 2 + ah_i
    };
    let align_left = if px_i >= ax_i {
        true
    } else if px_i + lw <= ax_i + aw_i {
        false
    } else {
        px_i * 2 + lw >= ax_i * 2 + aw_i
    };

    let offset_x = if align_left {
        px_i - ax_i
    } else {
        px_i + lw - (ax_i + aw_i)
    };
    let offset_y = if below {
        py_i - (ay_i + ah_i)
    } else {
        py_i + lh - ay_i
    };
    let offset_x =
        i32::try_from(offset_x).map_err(|_| "Wayland 弹层水平偏移超出协议范围".to_string())?;
    let offset_y =
        i32::try_from(offset_y).map_err(|_| "Wayland 弹层垂直偏移超出协议范围".to_string())?;

    use xdg_positioner::{Anchor, ConstraintAdjustment, Gravity};
    let anchor = match (align_left, below) {
        (true, true) => Anchor::BottomLeft,
        (false, true) => Anchor::BottomRight,
        (true, false) => Anchor::TopLeft,
        (false, false) => Anchor::TopRight,
    };
    let gravity = match (align_left, below) {
        (true, true) => Gravity::BottomRight,
        (false, true) => Gravity::BottomLeft,
        (true, false) => Gravity::TopRight,
        (false, false) => Gravity::TopLeft,
    };
    let constraint_adjustment = ConstraintAdjustment::FlipX
        | ConstraintAdjustment::FlipY
        | ConstraintAdjustment::SlideX
        | ConstraintAdjustment::SlideY;

    Ok(PopupPlacement {
        logical_width,
        logical_height,
        physical_width,
        physical_height,
        anchor_rect: (ax, ay, aw, ah),
        anchor,
        gravity,
        constraint_adjustment,
        offset: (offset_x, offset_y),
    })
}

fn configure_popup_positioner<D>(
    positioner: XdgPositioner,
    conn: &mut Connection<D>,
    placement: &PopupPlacement,
    parent_logical: (u32, u32),
) {
    positioner.set_size(
        conn,
        placement.logical_width as i32,
        placement.logical_height as i32,
    );
    positioner.set_anchor_rect(
        conn,
        placement.anchor_rect.0,
        placement.anchor_rect.1,
        placement.anchor_rect.2,
        placement.anchor_rect.3,
    );
    positioner.set_anchor(conn, placement.anchor);
    positioner.set_gravity(conn, placement.gravity);
    positioner.set_constraint_adjustment(conn, placement.constraint_adjustment);
    positioner.set_offset(conn, placement.offset.0, placement.offset.1);
    if positioner.version() >= 3 {
        positioner.set_parent_size(conn, parent_logical.0 as i32, parent_logical.1 as i32);
    }
}

fn can_reposition_popup_geometry(
    popup_version: u32,
    configured: bool,
    presented_once: bool,
    same_parent: bool,
    same_id: bool,
    same_logical_size: bool,
    geometry_changed: bool,
) -> bool {
    geometry_changed
        && popup_version >= 3
        && configured
        && presented_once
        && same_parent
        && same_id
        && same_logical_size
}

/// 接收端只支持文件复制语义；发送端 ergonomic API 尚未提供。
///
/// Wayland v3 的 `wl_data_offer.set_actions` 只能用于 drag-and-drop offer，
/// 且 `finish` 必须发生在已选择有效 action 之后。任何缺失、未知或非 Copy
/// 的选择都保守取消，而不是冒险向 compositor 发非法请求。
const DND_RECEIVER_ACTIONS: DndAction = DndAction::Copy;

fn dnd_enter_can_accept_copy(offer_version: u32, source_actions: Option<DndAction>) -> bool {
    offer_version < 3
        || source_actions.is_some_and(|actions| actions.contains(DND_RECEIVER_ACTIONS))
}

fn dnd_drop_can_receive_copy(
    offer_version: u32,
    selected_action: Option<DndAction>,
    has_mime: bool,
) -> bool {
    has_mime && (offer_version < 3 || selected_action == Some(DND_RECEIVER_ACTIONS))
}

fn dnd_drop_must_finish(offer_version: u32, selected_action: Option<DndAction>) -> bool {
    offer_version >= 3 && selected_action == Some(DND_RECEIVER_ACTIONS)
}

/// `wl_data_device` 拖放 URI list 的字节上限与整体读取截止时间。
const DND_MAX_BYTES: usize = 1024 * 1024;
const DND_READ_TIMEOUT: Duration = Duration::from_secs(5);

/// 有界 pipe 读取失败；绝不把截断或错误静默当作空数据。
#[derive(Debug, PartialEq, Eq)]
enum FdReadError {
    /// 截止时间前源端没有写完并关闭写端。
    Timeout,
    /// 数据超过上限。
    TooLarge { limit: usize },
    /// 底层读取失败。
    Io(String),
}

impl std::fmt::Display for FdReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Timeout => f.write_str("等待拖放源写入超时"),
            Self::TooLarge { limit } => write!(f, "拖放数据超过上限 {limit} 字节"),
            Self::Io(message) => write!(f, "读取拖放数据失败：{message}"),
        }
    }
}

/// 后台拖放读取线程的完成消息。
#[derive(Debug)]
enum DropWorkerMessage {
    /// URI list 已完整读取并通过校验；主线程收到后才发送 v3 `finish`。
    Ready {
        token: u64,
        paths: Vec<std::path::PathBuf>,
        x: f32,
        y: f32,
    },
    /// 读取（超时/超限/IO）或校验失败；主线程只销毁 offer，不发送 `finish`。
    Failed { token: u64, reason: String },
}

/// 已调用 `receive`、等待后台读取校验结果的 offer。
struct PendingDropOffer {
    offer: WlDataOffer,
    finish_on_success: bool,
}

#[derive(Debug)]
struct OwnedClipboardSource {
    source: WlDataSource,
    text: Arc<str>,
    generation: u64,
}

/// `zwp_text_input_v3.set_surrounding_text` 的最大文本长度（协议消息上限）。
const WAYLAND_SURROUNDING_MAX_BYTES: usize = 4000;

/// 本后端显式声明 surrounding-text 与删除能力；写回仍需请求令牌复核。
const WAYLAND_TEXT_INPUT_CAPABILITIES: TextStoreCapabilities =
    TextStoreCapabilities::READ_ONLY_SURROUNDING.with_delete_surrounding_text(true);

/// 一次提交给 compositor 的 surrounding-text；偏移是窗口内 UTF-8 字节数。
#[derive(Clone, Debug, PartialEq, Eq)]
struct WaylandSurroundingText {
    text: String,
    cursor: i32,
    anchor: i32,
}

/// 最近一次提交给 compositor 的载荷及对应的只读快照。
///
/// 载荷相同但修订号变化时仍必须刷新快照，否则后续删除请求会绑定旧修订号。
#[derive(Clone, Debug)]
struct CachedWaylandSurrounding {
    payload: WaylandSurroundingText,
    snapshot: TextStoreSnapshot,
}

/// 提交给 `zwp_text_input_v3.set_content_type` 的 `(hint, purpose)` 组合。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WaylandTextInputContentType {
    hint: zwp_text_input_v3::ContentHint,
    purpose: zwp_text_input_v3::ContentPurpose,
}

impl WaylandTextInputContentType {
    const NORMAL: Self = Self {
        hint: zwp_text_input_v3::ContentHint::None,
        purpose: zwp_text_input_v3::ContentPurpose::Normal,
    };
}

fn semantics_is_multiline(semantics: &Semantics) -> bool {
    semantics
        .props
        .iter()
        .any(|(name, value)| name == "multiline" && value == "true")
        || matches!(semantics.state.get("multiline"), Some(Json::Bool(true)))
}

/// 把焦点控件的角色与语义保守地映射为 Wayland content type。
///
/// 敏感字段优先映射为密码用途；普通文本只在显式声明多行时附带
/// `Multiline` 提示；显式数值输入映射为 `Number`。协议没有 search
/// purpose，因此搜索角色不伪造未知枚举值，回落到 `Normal/None`。
fn wayland_text_input_content_type(
    role: Role,
    semantics: &Semantics,
) -> WaylandTextInputContentType {
    if semantics.sensitive {
        return WaylandTextInputContentType {
            hint: zwp_text_input_v3::ContentHint::SensitiveData,
            purpose: zwp_text_input_v3::ContentPurpose::Password,
        };
    }
    let purpose = if role == Role::NUMBER_INPUT {
        zwp_text_input_v3::ContentPurpose::Number
    } else {
        zwp_text_input_v3::ContentPurpose::Normal
    };
    let hint = if role == Role::TEXT_INPUT && semantics_is_multiline(semantics) {
        zwp_text_input_v3::ContentHint::Multiline
    } else {
        zwp_text_input_v3::ContentHint::None
    };
    WaylandTextInputContentType { hint, purpose }
}

fn find_widget<'a>(root: &'a dyn Widget, target: &str) -> Option<&'a dyn Widget> {
    if root.id() == target {
        return Some(root);
    }
    root.children()
        .iter()
        .find_map(|child| find_widget(child.as_ref(), target))
}

fn wayland_focused_content_type(tree: &UiTree) -> WaylandTextInputContentType {
    let Some(id) = tree.focus() else {
        return WaylandTextInputContentType::NORMAL;
    };
    let widget = tree.find(id).or_else(|| {
        tree.popups()
            .iter()
            .rev()
            .find_map(|popup| find_widget(popup.widget(), id))
    });
    widget
        .map(|widget| wayland_text_input_content_type(widget.role(), &widget.semantics()))
        .unwrap_or(WaylandTextInputContentType::NORMAL)
}

/// 仅覆盖 content type 与 enable/disable 状态机的请求出口，便于单测记录
/// 精确的请求顺序；生产实现直接转发到 `zwp_text_input_v3`。
trait TextInputContentRequests {
    fn set_content_type(
        &mut self,
        hint: zwp_text_input_v3::ContentHint,
        purpose: zwp_text_input_v3::ContentPurpose,
    );
    fn enable(&mut self);
    fn disable(&mut self);
}

struct WaylandTextInputContentRequests<'a> {
    input: ZwpTextInputV3,
    conn: &'a mut Connection<State>,
}

impl TextInputContentRequests for WaylandTextInputContentRequests<'_> {
    fn set_content_type(
        &mut self,
        hint: zwp_text_input_v3::ContentHint,
        purpose: zwp_text_input_v3::ContentPurpose,
    ) {
        self.input.set_content_type(self.conn, hint, purpose);
    }

    fn enable(&mut self) {
        self.input.enable(self.conn);
    }

    fn disable(&mut self) {
        self.input.disable(self.conn);
    }
}

/// 同步文本输入启用状态和 content type，返回调用方是否需要提交。
///
/// 启用时先发送 `set_content_type` 再发送 `enable`；已启用时仅在焦点控件
/// 映射出的组合变化后才重发。禁用时清空缓存，保证下次重新启用必定先发送
/// content type。
fn sync_text_input_content_type<C: TextInputContentRequests>(
    state: &mut State,
    requests: &mut C,
    want_enabled: bool,
    content_type: WaylandTextInputContentType,
) -> bool {
    if !want_enabled {
        state.last_text_input_content_type = None;
        if !state.text_input_enabled {
            return false;
        }
        requests.disable();
        state.text_input_enabled = false;
        return true;
    }

    if !state.text_input_enabled {
        requests.set_content_type(content_type.hint, content_type.purpose);
        state.last_text_input_content_type = Some(content_type);
        requests.enable();
        state.text_input_enabled = true;
        return true;
    }

    if state.last_text_input_content_type != Some(content_type) {
        requests.set_content_type(content_type.hint, content_type.purpose);
        state.last_text_input_content_type = Some(content_type);
        return true;
    }
    false
}

/// 把只读文本存储快照转换成 Wayland 载荷；任何契约不满足都返回 `None`。
///
/// Wayland 的 cursor/anchor 与值模型同为 UTF-8 字节偏移，但协议消息有
/// 4000 字节上限，且 `CString` 不能含 NUL；越界或非字符边界一律 fail closed。
fn wayland_surrounding_payload(snapshot: &TextStoreSnapshot) -> Option<WaylandSurroundingText> {
    if !snapshot.is_editable() || !snapshot.capabilities().surrounding_text {
        return None;
    }
    let text = snapshot.text();
    if text.len() > WAYLAND_SURROUNDING_MAX_BYTES || text.as_bytes().contains(&0) {
        return None;
    }
    let window_start = snapshot.window_start();
    let selection = snapshot.selection();
    let cursor = selection.cursor().checked_sub(window_start)?;
    let anchor = selection.anchor().checked_sub(window_start)?;
    if cursor > text.len() || anchor > text.len() {
        return None;
    }
    if !text.is_char_boundary(cursor) || !text.is_char_boundary(anchor) {
        return None;
    }
    Some(WaylandSurroundingText {
        text: text.to_string(),
        cursor: i32::try_from(cursor).ok()?,
        anchor: i32::try_from(anchor).ok()?,
    })
}

/// 把 UI 物理坐标里的 IME 锚点/完整 caret 矩形换算成 surface-local 逻辑矩形。
///
/// `zwp_text_input_v3.set_cursor_rectangle` 使用 surface-local 逻辑坐标，而
/// 控件 `ime_caret_rect()` 与 `Host::ime_position` 使用窗口物理像素。只有锚点
/// 恰好落在完整 caret 矩形底边（`ime_anchor()` 契约）且尺寸有限为正时才提交
/// 完整矩形；宿主改写的候选点、缺失矩形或非法几何继续退回 1×1 锚点。
fn wayland_cursor_rectangle(
    position: (f32, f32),
    caret: Option<Rect>,
    scale: f32,
) -> (i32, i32, i32, i32) {
    let scale = if scale.is_finite() && scale >= 1.0 {
        scale
    } else {
        1.0
    };
    let (x, y) = position;
    let logical = |value: f32| (value / scale).round() as i32;
    let fallback = || (logical(x), logical(y), 1, 1);
    let Some(caret) = caret else {
        return fallback();
    };
    if !caret.x.is_finite()
        || !caret.y.is_finite()
        || !caret.w.is_finite()
        || !caret.h.is_finite()
        || caret.w <= 0.0
        || caret.h <= 0.0
    {
        return fallback();
    }
    let bottom = caret.y + caret.h;
    if (caret.x - x).abs() > 0.5 || (bottom - y).abs() > 0.5 {
        return fallback();
    }
    (
        logical(caret.x),
        logical(caret.y),
        logical(caret.w).max(1),
        logical(caret.h).max(1),
    )
}

/// 将窗口物理坐标中的 IME 锚点换算到指定表面的 surface-local 逻辑坐标。
///
/// 主表面 origin 为 `(0, 0)`；原生弹层 origin 是树内自然摆放矩形左上角。
/// origin 或输入坐标非法时返回 `None`，调用方应跳过 cursor rectangle，而不是
/// 把错误的窗口坐标发给当前 text-input 表面。
fn wayland_cursor_rectangle_for_origin(
    position: (f32, f32),
    caret: Option<Rect>,
    origin: PopupOrigin,
) -> Option<(i32, i32, i32, i32)> {
    if !origin.is_valid() || !position.0.is_finite() || !position.1.is_finite() {
        return None;
    }
    let x = position.0 - origin.x;
    let y = position.1 - origin.y;
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    let caret =
        caret.map(|caret| Rect::new(caret.x - origin.x, caret.y - origin.y, caret.w, caret.h));
    Some(wayland_cursor_rectangle((x, y), caret, origin.scale))
}

/// `xdg_toplevel.configure` 状态位解码结果。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ToplevelStates {
    maximized: bool,
    fullscreen: bool,
    activated: bool,
    suspended: bool,
}

/// 最近一次 `xdg_toplevel.configure`（仍需等待对应 `xdg_surface.configure` 生效）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ToplevelConfigure {
    width: i32,
    height: i32,
    states: ToplevelStates,
}

/// 顶层窗口的激活/挂起两轴状态机。
///
/// 初始基线与 `AppHost` 一致：激活且未挂起。每条轴只在真实转换时产生事件，
/// 避免重复的 configure 污染事件队列。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PlatformLifecycleState {
    active: bool,
    suspended: bool,
}

impl PlatformLifecycleState {
    const fn new() -> Self {
        Self {
            active: true,
            suspended: false,
        }
    }

    fn set_active(&mut self, active: bool) -> Option<LifecycleEvent> {
        if self.active == active {
            return None;
        }
        self.active = active;
        Some(if active {
            LifecycleEvent::Activated
        } else {
            LifecycleEvent::Deactivated
        })
    }

    fn set_suspended(&mut self, suspended: bool) -> Option<LifecycleEvent> {
        if self.suspended == suspended {
            return None;
        }
        self.suspended = suspended;
        Some(if suspended {
            LifecycleEvent::Suspended
        } else {
            LifecycleEvent::Resumed
        })
    }

    /// 应用一次 configure 快照，返回按“激活轴、挂起轴”顺序排列的转换事件。
    fn apply_configure(&mut self, states: ToplevelStates) -> [Option<LifecycleEvent>; 2] {
        [
            self.set_active(states.activated),
            self.set_suspended(states.suspended),
        ]
    }
}

/// 协议事件回调与窗口线程之间的共享状态。
struct State {
    events: Vec<RawEvent>,
    configure_serial: Option<u32>,
    toplevel_configure: Option<ToplevelConfigure>,
    close_requested: bool,
    frame_acknowledged: u64,
    released: Vec<wayrs_client::core::ObjectId>,
    configure_ack_count: u64,
    fatal_error: Option<String>,

    output_scales: HashMap<wayrs_client::core::ObjectId, i32>,
    surface_outputs: HashSet<wayrs_client::core::ObjectId>,
    fractional_scale: Option<f32>,
    /// fractional-scale-v1 对象到所属表面的映射（主表面与原生弹层共用）。
    fractional_surfaces: HashMap<wayrs_client::core::ObjectId, wayrs_client::core::ObjectId>,
    /// 原生弹层表面各自的 preferred fractional scale（120 分之一为单位换算后）。
    popup_fractional_scales: HashMap<wayrs_client::core::ObjectId, f32>,
    /// 原生弹层表面当前进入的输出集合；用于无 fractional 时回退整数 scale。
    popup_surface_outputs:
        HashMap<wayrs_client::core::ObjectId, HashSet<wayrs_client::core::ObjectId>>,
    scale: f32,

    capabilities: WaylandCapabilities,
    surface_id: Option<wayrs_client::core::ObjectId>,
    pointer_surface: Option<wayrs_client::core::ObjectId>,
    popup_surface_origins: HashMap<wayrs_client::core::ObjectId, PopupOrigin>,
    popup_xdg_surfaces: HashMap<wayrs_client::core::ObjectId, u64>,
    popup_xdg_popups: HashMap<wayrs_client::core::ObjectId, u64>,
    popup_configures: HashMap<u64, PopupConfigure>,
    popup_configure_serials: HashMap<u64, u32>,
    popup_done: HashSet<u64>,
    popup_tokens: HashMap<u64, PopupTokenRecord>,
    dismiss_native_popups: bool,
    popup_event_seen: bool,
    pointer: Option<WlPointer>,
    keyboard: Option<WlKeyboard>,
    touch: Option<WlTouch>,
    touch_tracker: TouchTracker,
    touch_targets: HashMap<i32, TouchTarget>,
    pointer_focus: bool,
    pointer_enter_serial: Option<u32>,
    grab_input_serial: Option<u32>,
    cursor_shape_manager: Option<WpCursorShapeManagerV1>,
    cursor_shape_device: Option<WpCursorShapeDeviceV1>,
    cursor_applied: Option<Cursor>,
    cursor_error_shape: Option<Cursor>,
    keyboard_focus: bool,
    keyboard_surface: Option<wayrs_client::core::ObjectId>,
    last_pointer: Option<(f32, f32)>,
    pressed_mouse_buttons: Vec<MouseButton>,
    keyboard_mods: ModifierState,
    keymap: Option<XkbKeymap>,
    compose: ComposeState,
    compose_pressed: HashSet<u32>,
    pressed_keys: HashMap<u32, Option<Key>>,
    repeat: Option<RepeatState>,
    repeat_rate_hz: i32,
    repeat_delay_ms: i32,
    keymap_bytes: usize,

    presentation_clock_id: Option<u32>,
    presentation_presented: u64,
    presentation_discarded: u64,
    presentation_last_latency_ns: Option<u64>,
    presentation_last_refresh_ns: Option<u32>,
    presentation_last_sequence: u64,
    presentation_last_flags: u32,
    presentation_pending: HashMap<wayrs_client::core::ObjectId, Option<u64>>,

    text_input: Option<ZwpTextInputV3>,
    text_input_enabled: bool,
    text_input_surface: Option<wayrs_client::core::ObjectId>,
    last_text_input_content_type: Option<WaylandTextInputContentType>,
    last_surrounding: Option<CachedWaylandSurrounding>,
    ime_commit_since_surrounding: bool,
    ime_epoch: u64,
    ime_composition_active: bool,
    /// 已观测到的控件焦点身份；`None` 表示尚未建立基线，`Some(None)` 表示
    /// 已观测到没有焦点控件。
    ime_focus_observed: Option<Option<String>>,
    pending_preedit: Option<PendingPreedit>,
    pending_delete: Option<PendingDeleteSurroundingText>,
    pending_commit: Option<String>,

    offers: HashMap<wayrs_client::core::ObjectId, WlDataOffer>,
    offer_mimes: HashMap<wayrs_client::core::ObjectId, Vec<String>>,
    offer_source_actions: HashMap<wayrs_client::core::ObjectId, DndAction>,
    offer_actions: HashMap<wayrs_client::core::ObjectId, DndAction>,
    selection_offer: Option<WlDataOffer>,
    selection_mimes: Vec<String>,
    dnd_offer: Option<WlDataOffer>,
    dnd_mimes: Vec<String>,
    dnd_surface: Option<wayrs_client::core::ObjectId>,
    dnd_position: (f32, f32),
    pending_drop_offers: HashMap<u64, PendingDropOffer>,
    next_drop_token: u64,
    drop_tx: mpsc::Sender<DropWorkerMessage>,
    drop_wake: Option<Arc<WakePipe>>,

    clipboard: Option<Arc<crate::clipboard::ClipboardBridge>>,
    clipboard_sources: HashMap<wayrs_client::core::ObjectId, OwnedClipboardSource>,
}

impl State {
    fn new(drop_tx: mpsc::Sender<DropWorkerMessage>) -> Self {
        Self {
            events: Vec::new(),
            configure_serial: None,
            toplevel_configure: None,
            close_requested: false,
            frame_acknowledged: 0,
            released: Vec::new(),
            configure_ack_count: 0,
            fatal_error: None,
            output_scales: HashMap::new(),
            surface_outputs: HashSet::new(),
            fractional_scale: None,
            fractional_surfaces: HashMap::new(),
            popup_fractional_scales: HashMap::new(),
            popup_surface_outputs: HashMap::new(),
            scale: 1.0,
            capabilities: WaylandCapabilities::default(),
            surface_id: None,
            pointer_surface: None,
            popup_surface_origins: HashMap::new(),
            popup_xdg_surfaces: HashMap::new(),
            popup_xdg_popups: HashMap::new(),
            popup_configures: HashMap::new(),
            popup_configure_serials: HashMap::new(),
            popup_done: HashSet::new(),
            popup_tokens: HashMap::new(),
            dismiss_native_popups: false,
            popup_event_seen: false,
            pointer: None,
            keyboard: None,
            touch: None,
            touch_tracker: TouchTracker::default(),
            touch_targets: HashMap::new(),
            pointer_focus: false,
            pointer_enter_serial: None,
            grab_input_serial: None,
            cursor_shape_manager: None,
            cursor_shape_device: None,
            cursor_applied: None,
            cursor_error_shape: None,
            keyboard_focus: false,
            keyboard_surface: None,
            last_pointer: None,
            pressed_mouse_buttons: Vec::new(),
            keyboard_mods: ModifierState::default(),
            keymap: None,
            compose: ComposeState::new(),
            compose_pressed: HashSet::new(),
            pressed_keys: HashMap::new(),
            repeat: None,
            repeat_rate_hz: 25,
            repeat_delay_ms: 600,
            keymap_bytes: 0,
            presentation_clock_id: None,
            presentation_presented: 0,
            presentation_discarded: 0,
            presentation_last_latency_ns: None,
            presentation_last_refresh_ns: None,
            presentation_last_sequence: 0,
            presentation_last_flags: 0,
            presentation_pending: HashMap::new(),
            text_input: None,
            text_input_enabled: false,
            text_input_surface: None,
            last_text_input_content_type: None,
            last_surrounding: None,
            ime_commit_since_surrounding: false,
            ime_epoch: 1,
            ime_composition_active: false,
            ime_focus_observed: None,
            pending_preedit: None,
            pending_delete: None,
            pending_commit: None,
            offers: HashMap::new(),
            offer_mimes: HashMap::new(),
            offer_source_actions: HashMap::new(),
            offer_actions: HashMap::new(),
            selection_offer: None,
            selection_mimes: Vec::new(),
            dnd_offer: None,
            dnd_mimes: Vec::new(),
            dnd_surface: None,
            dnd_position: (0.0, 0.0),
            pending_drop_offers: HashMap::new(),
            next_drop_token: 1,
            drop_tx,
            drop_wake: None,
            clipboard: None,
            clipboard_sources: HashMap::new(),
        }
    }

    fn set_output_scale(&mut self, output: wayrs_client::core::ObjectId, factor: i32) {
        if factor > 0 {
            self.output_scales.insert(output, factor);
        }
    }

    fn enter_output(&mut self, output: wayrs_client::core::ObjectId) {
        self.surface_outputs.insert(output);
        self.output_scales.entry(output).or_insert(1);
    }

    fn leave_output(&mut self, output: wayrs_client::core::ObjectId) {
        self.surface_outputs.remove(&output);
    }

    fn enter_popup_output(
        &mut self,
        surface: wayrs_client::core::ObjectId,
        output: wayrs_client::core::ObjectId,
    ) {
        self.popup_surface_outputs
            .entry(surface)
            .or_default()
            .insert(output);
        self.output_scales.entry(output).or_insert(1);
        self.popup_event_seen = true;
    }

    fn leave_popup_output(
        &mut self,
        surface: wayrs_client::core::ObjectId,
        output: wayrs_client::core::ObjectId,
    ) {
        if let Some(outputs) = self.popup_surface_outputs.get_mut(&surface) {
            outputs.remove(&output);
        }
        self.popup_event_seen = true;
    }

    /// 计算指定表面应使用的缓冲缩放。
    ///
    /// 主表面沿用 `effective_scale`；原生弹层优先采用 compositor 为它单独发送的
    /// `wp_fractional_scale_v1.preferred_scale`，其次取它所在输出的最大整数 scale，
    /// 两者都缺失时回退到主窗口当前 scale（而不是全局最大输出，避免跨输出误用）。
    fn popup_surface_scale(&self, surface: wayrs_client::core::ObjectId, fallback: f32) -> f32 {
        if self.surface_id == Some(surface) {
            return self.effective_scale();
        }
        if let Some(scale) = self
            .popup_fractional_scales
            .get(&surface)
            .copied()
            .filter(|scale| scale.is_finite() && *scale >= 1.0)
        {
            return scale;
        }
        if let Some(scale) = self
            .popup_surface_outputs
            .get(&surface)
            .and_then(|outputs| {
                outputs
                    .iter()
                    .filter_map(|output| self.output_scales.get(output).copied())
                    .filter(|scale| *scale > 0)
                    .max()
            })
        {
            return scale as f32;
        }
        if fallback.is_finite() && fallback >= 1.0 {
            fallback
        } else {
            1.0
        }
    }

    /// 应用 compositor 的 preferred fractional scale（120 分之一单位）。
    ///
    /// 返回是否接受该值；低于 1.0 或非有限值被忽略并保留既有回退。主表面立即
    /// 重算 `effective_scale`，弹层记录 per-surface scale 并触发下一帧原地重建。
    fn apply_surface_fractional_scale(
        &mut self,
        surface: wayrs_client::core::ObjectId,
        scale_120ths: u32,
    ) -> bool {
        let scale = scale_120ths as f32 / 120.0;
        if !scale.is_finite() || scale < 1.0 {
            return false;
        }
        if self.surface_id == Some(surface) {
            self.fractional_scale = Some(scale);
            self.scale = self.effective_scale();
        } else {
            self.popup_fractional_scales.insert(surface, scale);
            self.popup_event_seen = true;
        }
        true
    }

    fn integer_output_scale(&self) -> i32 {
        self.surface_outputs
            .iter()
            .filter_map(|output| self.output_scales.get(output).copied())
            .filter(|scale| *scale > 0)
            .max()
            .or_else(|| {
                self.output_scales
                    .values()
                    .copied()
                    .filter(|scale| *scale > 0)
                    .max()
            })
            .unwrap_or(1)
    }

    fn effective_scale(&self) -> f32 {
        self.fractional_scale
            .filter(|scale| scale.is_finite() && *scale >= 1.0)
            .unwrap_or_else(|| self.integer_output_scale() as f32)
    }

    /// 指针所在表面的缩放：主表面取 `effective_scale`，原生弹层取该弹层自己的
    /// preferred / output scale；尚未跟踪到指针表面时回退主窗口 `main_scale`。
    ///
    /// 客户端 `wl_shm` 回退光标按此缩放栅格化，避免把主窗口 scale 错用到
    /// 不同缩放输出上的弹层。
    fn pointer_cursor_scale(&self, main_scale: f32) -> f32 {
        match self.pointer_surface {
            Some(surface) => self.popup_surface_scale(surface, main_scale),
            None => {
                if main_scale.is_finite() && main_scale >= 1.0 {
                    main_scale
                } else {
                    1.0
                }
            }
        }
    }

    fn surface_origin(
        &self,
        surface: wayrs_client::core::ObjectId,
        main_scale: f32,
    ) -> Option<PopupOrigin> {
        if self.surface_id == Some(surface) {
            return PopupOrigin::main(main_scale);
        }
        self.popup_surface_origins
            .get(&surface)
            .copied()
            .filter(|origin| origin.is_valid())
    }

    fn translate_surface_point(
        &self,
        surface: wayrs_client::core::ObjectId,
        x: f32,
        y: f32,
        main_scale: f32,
    ) -> Option<(f32, f32)> {
        self.surface_origin(surface, main_scale)?.translate(x, y)
    }

    fn record_pointer_button_serial(&mut self, serial: u32, pressed: bool) -> bool {
        if !pressed || !self.pointer_focus {
            return false;
        }
        let Some(surface) = self.pointer_surface else {
            return false;
        };
        if self.surface_origin(surface, self.scale).is_none() {
            return false;
        }
        if !self
            .last_pointer
            .is_some_and(|(x, y)| x.is_finite() && y.is_finite())
        {
            return false;
        }
        self.grab_input_serial = Some(serial);
        true
    }

    fn record_keyboard_key_serial(&mut self, serial: u32, pressed: bool) -> bool {
        if !pressed || !self.keyboard_focus {
            return false;
        }
        let Some(surface) = self.keyboard_surface else {
            return false;
        };
        if self.surface_origin(surface, self.scale).is_none() {
            return false;
        }
        self.grab_input_serial = Some(serial);
        true
    }

    fn record_touch_down_serial(
        &mut self,
        surface: wayrs_client::core::ObjectId,
        serial: u32,
        scale: f32,
    ) -> bool {
        if self.surface_origin(surface, scale).is_none() {
            return false;
        }
        self.grab_input_serial = Some(serial);
        true
    }

    fn clear_grab_input_serial(&mut self) {
        self.grab_input_serial = None;
    }

    /// 原子登记弹层 grab 并消费匹配的窗口输入 serial。
    ///
    /// token 不存在、token 已登记过 grab 或 serial 不匹配时都不得改变现有状态；
    /// 只有确定为即将发送 `xdg_popup.grab` 的调用才会消费 serial。
    fn consume_grab_serial_for_popup(&mut self, token: u64, serial: u32) -> bool {
        if self.grab_input_serial != Some(serial) {
            return false;
        }
        let Some(record) = self.popup_tokens.get_mut(&token) else {
            return false;
        };
        if record.grab_serial.is_some() {
            return false;
        }
        record.grab_serial = Some(serial);
        self.grab_input_serial = None;
        true
    }

    fn has_grabbing_popup(&self) -> bool {
        self.popup_tokens
            .values()
            .any(|record| record.grab_serial.is_some())
    }

    fn ime_surface_origin(&self, main_scale: f32) -> Option<PopupOrigin> {
        if let Some(surface) = self.text_input_surface {
            return self.surface_origin(surface, main_scale);
        }
        if let Some(surface) = self.keyboard_surface {
            return self.surface_origin(surface, main_scale);
        }
        PopupOrigin::main(main_scale)
    }

    fn clear_window_session_state(&mut self) {
        self.grab_input_serial = None;
        self.keyboard_surface = None;
        self.text_input_surface = None;
        self.popup_tokens.clear();
        self.fractional_surfaces.clear();
        self.popup_fractional_scales.clear();
        self.popup_surface_outputs.clear();
    }

    fn push_event(&mut self, event: RawEvent) {
        self.events.push(event);
    }

    fn forget_offer(&mut self, id: wayrs_client::core::ObjectId) {
        self.offers.remove(&id);
        self.offer_mimes.remove(&id);
        self.offer_source_actions.remove(&id);
        self.offer_actions.remove(&id);
    }

    fn translate_dnd_point(
        &self,
        surface: wayrs_client::core::ObjectId,
        x: f32,
        y: f32,
    ) -> (f32, f32) {
        translated_fixed_position(
            self.translate_surface_point(surface, x, y, self.scale),
            x,
            y,
            self.scale,
        )
    }
}

fn translated_fixed_position(
    translated: Option<(f32, f32)>,
    x: f32,
    y: f32,
    fallback_scale: f32,
) -> (f32, f32) {
    translated.unwrap_or_else(|| {
        let scale = if fallback_scale.is_finite() && fallback_scale >= 1.0 {
            fallback_scale
        } else {
            1.0
        };
        (x * scale, y * scale)
    })
}

/// 当前线程的 Wayland 连接与所有协议对象。
struct ProtocolObjects {
    compositor: WlCompositor,
    shm: WlShm,
    xdg_wm_base: XdgWmBase,
    seat: Option<WlSeat>,
    viewporter: Option<WpViewporter>,
    fractional_manager: Option<WpFractionalScaleManagerV1>,
    presentation: Option<WpPresentation>,
    text_input_manager: Option<ZwpTextInputManagerV3>,
    data_device_manager: Option<WlDataDeviceManager>,
    data_device: Option<WlDataDevice>,
    outputs: Vec<WlOutput>,
    surface: WlSurface,
    xdg_surface: XdgSurface,
    toplevel: XdgToplevel,
    viewport: Option<WpViewport>,
    fractional: Option<WpFractionalScaleV1>,
}

struct CursorSurface {
    surface: WlSurface,
    buffer: ShmBuffer,
    hotspot_x: i32,
    hotspot_y: i32,
}

/// 跨线程唤醒：向 pipe 写一个字节，使 `poll` 立即返回。
struct WakePipe {
    read: OwnedFd,
    write: OwnedFd,
}

impl WakePipe {
    fn new() -> Result<Self, String> {
        let mut fds = [0i32; 2];
        let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) };
        if rc != 0 {
            return Err(format!(
                "Wayland 唤醒 pipe 创建失败：{}",
                io::Error::last_os_error()
            ));
        }
        Ok(Self {
            read: unsafe { OwnedFd::from_raw_fd(fds[0]) },
            write: unsafe { OwnedFd::from_raw_fd(fds[1]) },
        })
    }

    fn as_raw_fds(&self) -> (i32, i32) {
        (self.read.as_raw_fd(), self.write.as_raw_fd())
    }

    fn drain(&self) {
        let mut buf = [0u8; 64];
        loop {
            let n =
                unsafe { libc::read(self.read.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                break;
            }
        }
    }
}

impl Waker for WakePipe {
    fn wake(&self) {
        let byte = 1u8;
        loop {
            let written =
                unsafe { libc::write(self.write.as_raw_fd(), (&byte as *const u8).cast(), 1) };
            if written >= 0 {
                return;
            }
            if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                return;
            }
        }
    }
}

struct PopupEntry {
    token: u64,
    id: String,
    surface: WlSurface,
    xdg_surface: XdgSurface,
    xdg_popup: XdgPopup,
    parent_surface: wayrs_client::core::ObjectId,
    viewport: Option<WpViewport>,
    fractional: Option<WpFractionalScaleV1>,
    soft: SoftBackend,
    buffers: [Option<ShmBuffer>; 2],
    retired_buffers: Vec<ShmBuffer>,
    next_buffer: usize,
    rect: Rect,
    anchor: Rect,
    logical_width: u32,
    logical_height: u32,
    physical_width: u32,
    physical_height: u32,
    scale: f32,
    parent_logical: (u32, u32),
    placement: PopupPlacement,
    configured: bool,
    presented_once: bool,
    needs_repaint: bool,
    #[cfg(feature = "a11y")]
    a11y: Option<crate::a11y::NativePopupA11y>,
}

impl PopupEntry {
    fn matches_layer(
        &self,
        layer: &NativePopupLayer,
        placement: PopupPlacement,
        parent_surface: wayrs_client::core::ObjectId,
        parent_logical: (u32, u32),
    ) -> bool {
        self.id == layer.id
            && self.rect == layer.rect
            && self.anchor == layer.anchor
            && self.parent_surface == parent_surface
            && self.parent_logical == parent_logical
            && self.placement == placement
    }
}

struct PopupSyncResult {
    presented: bool,
    retry: bool,
}

/// 原生 Wayland 顶层窗口。
pub(crate) struct WaylandWindow {
    conn: Connection<State>,
    state: State,
    objects: ProtocolObjects,
    wake: Arc<WakePipe>,
    drop_rx: mpsc::Receiver<DropWorkerMessage>,

    logical_width: u32,
    logical_height: u32,
    width: u32,
    height: u32,
    scale: f32,
    buffer_scale: i32,
    use_viewport: bool,
    configured: bool,
    fullscreen: bool,
    maximized: bool,
    lifecycle_state: PlatformLifecycleState,
    reported_window_state: WindowState,
    terminated: bool,
    forced_close: bool,
    theme_mode: Option<y901_ui::theme::ThemeMode>,
    window_attributes: WindowAttributes,

    soft: SoftBackend,
    fonts: WaylandFontSystem,
    font: y901_runtime::FontConfig,
    theme: Option<Theme>,
    #[cfg(feature = "a11y")]
    a11y: crate::a11y::WaylandA11y,
    buffers: [Option<ShmBuffer>; 2],
    /// resize 前仍可能被 compositor 使用的 buffer。收到 `release` 后再销毁，
    /// 避免在 compositor 读取共享内存时 munmap 造成 use-after-free。
    retired_buffers: Vec<ShmBuffer>,
    next_buffer: usize,
    cursor_theme: CursorTheme,
    cursor_surfaces: [Option<CursorSurface>; cursor::CURSOR_SHAPE_COUNT],
    cursor_scale: u32,

    popup_entries: Vec<PopupEntry>,
    popup_next_token: u64,
    popup_next_reposition_token: u32,
    popup_repaint_hint: bool,
    main_mapped: bool,
    popups_created: u64,
    popup_configure_acks: u64,
    popup_frames_presented: u64,
    popup_dismissals: u64,
    popup_fallbacks: u64,
}

const MAX_SURFACE_DIM: u32 = 16384;
const MAX_PENDING_PRESENTATION_FEEDBACK: usize = 64;

impl WaylandWindow {
    /// 创建顶层窗口。失败时不 panic，返回可读错误。
    pub(crate) fn create(options: &Options) -> Result<Self, String> {
        options.window_attributes().validate()?;
        if options.window_attributes().position().is_some()
            || options.window_attributes().clears_position()
        {
            return Err("Wayland 原生后端不支持客户端指定顶层窗口位置".to_string());
        }

        let mut conn = Connection::<State>::connect().map_err(|error| {
            format!(
                "无法连接原生 Wayland compositor（WAYLAND_DISPLAY/XDG_RUNTIME_DIR：{error}）。\
                 XWayland 会话请使用默认 X11 后端"
            )
        })?;
        conn.blocking_roundtrip()
            .map_err(|error| format!("Wayland 初始 roundtrip 失败：{error}"))?;
        let wake = Arc::new(WakePipe::new()?);

        let compositor = conn
            .bind_singleton::<WlCompositor>(4)
            .map_err(|error| format!("Wayland 缺少 wl_compositor v4：{error}"))?;
        let shm = conn
            .bind_singleton::<WlShm>(1)
            .map_err(|error| format!("Wayland 缺少 wl_shm：{error}"))?;
        let xdg_wm_base = conn
            .bind_singleton::<XdgWmBase>(1..=6)
            .map_err(|error| format!("Wayland 缺少 xdg_wm_base：{error}"))?;
        conn.set_callback_for(xdg_wm_base, |ctx: EventCtx<State, XdgWmBase>| {
            if let xdg_wm_base::Event::Ping(serial) = ctx.event {
                ctx.proxy.pong(ctx.conn, serial);
            }
        });

        let seat = conn.bind_singleton::<WlSeat>(1..=7).ok();
        let viewporter = conn.bind_singleton::<WpViewporter>(1).ok();
        // fractional-scale-v1 必须与 viewporter 一起使用：没有 viewport 时
        // 无法把分数缩放的物理 buffer 映射回逻辑表面。
        let fractional_manager =
            viewporter.and_then(|_| conn.bind_singleton::<WpFractionalScaleManagerV1>(1).ok());
        let presentation = conn.bind_singleton::<WpPresentation>(1..=2).ok();
        let cursor_shape_manager = conn.bind_singleton::<WpCursorShapeManagerV1>(1..=2).ok();
        let text_input_manager = conn.bind_singleton::<ZwpTextInputManagerV3>(1).ok();
        let data_device_manager = conn.bind_singleton::<WlDataDeviceManager>(1..=3).ok();
        if let Some(presentation) = presentation {
            conn.set_callback_for(presentation, |ctx: EventCtx<State, WpPresentation>| {
                if let wp_presentation::Event::ClockId(clock_id) = ctx.event {
                    ctx.state.presentation_clock_id = Some(clock_id);
                }
            });
        }

        let (drop_tx, drop_rx) = mpsc::channel::<DropWorkerMessage>();
        let mut state = State::new(drop_tx);
        state.drop_wake = Some(Arc::clone(&wake));
        state.capabilities.compositor_version = compositor.version();
        state.capabilities.xdg_wm_base_version = xdg_wm_base.version();
        state.capabilities.seat = seat.is_some();
        state.capabilities.viewporter = viewporter.is_some();
        state.capabilities.fractional_scale = fractional_manager.is_some();
        state.capabilities.presentation = presentation.is_some();
        state.capabilities.cursor_shape_protocol = cursor_shape_manager.is_some();
        state.capabilities.text_input = text_input_manager.is_some();
        state.capabilities.data_device = data_device_manager.is_some();
        state.cursor_shape_manager = cursor_shape_manager;

        // 枚举所有 wl_output 并记录各自整数缩放；最终缩放取 surface 当前
        // 所在输出中的最大值，尚未进入任何输出时才回退到全局最大值。
        let output_globals: Vec<_> = conn
            .globals()
            .iter()
            .filter(|global| global.is::<WlOutput>())
            .cloned()
            .collect();
        let mut outputs = Vec::with_capacity(output_globals.len());
        for global in output_globals {
            let Ok(output) = global.bind_with_cb::<WlOutput, State, _>(&mut conn, 1..=3, |ctx| {
                if let wl_output::Event::Scale(factor) = ctx.event {
                    ctx.state.set_output_scale(ctx.proxy.id(), factor);
                }
            }) else {
                continue;
            };
            state.output_scales.entry(output.id()).or_insert(1);
            outputs.push(output);
        }

        if let Some(seat) = seat {
            conn.set_callback_for(seat, seat_callback);
        }

        let (surface, xdg_surface, toplevel) =
            create_shell_objects(&mut conn, &compositor, &xdg_wm_base);
        state.surface_id = Some(surface.id());
        conn.set_callback_for(surface, surface_callback);
        conn.set_callback_for(xdg_surface, |ctx: EventCtx<State, XdgSurface>| {
            if let xdg_surface::Event::Configure(serial) = ctx.event {
                ctx.state.configure_serial = Some(serial);
            }
        });
        conn.set_callback_for(toplevel, |ctx: EventCtx<State, XdgToplevel>| {
            match ctx.event {
                xdg_toplevel::Event::Configure(xdg_toplevel::ConfigureArgs {
                    width,
                    height,
                    states,
                }) => {
                    ctx.state.toplevel_configure = Some(ToplevelConfigure {
                        width,
                        height,
                        states: decode_toplevel_states(&states),
                    });
                }
                xdg_toplevel::Event::Close => {
                    ctx.state.close_requested = true;
                }
                xdg_toplevel::Event::ConfigureBounds { .. }
                | xdg_toplevel::Event::WmCapabilities { .. }
                | _ => {}
            }
        });

        // 创建 data device 与 text input（若 seat 可用）。
        let data_device = match (data_device_manager, seat) {
            (Some(manager), Some(seat)) => {
                let device = manager.get_data_device(&mut conn, seat);
                conn.set_callback_for(device, data_device_callback);
                Some(device)
            }
            _ => None,
        };
        if data_device.is_some() {
            let waker: Arc<dyn Waker> = wake.clone();
            state.clipboard = Some(crate::clipboard::global_hub().register(waker));
        }
        let text_input = match (text_input_manager, seat) {
            (Some(manager), Some(seat)) => {
                let input = manager.get_text_input(&mut conn, seat);
                conn.set_callback_for(input, text_input_callback);
                Some(input)
            }
            _ => None,
        };
        state.text_input = text_input;
        state.capabilities.text_input = text_input.is_some();
        state.capabilities.data_device = data_device.is_some();

        let viewport = viewporter.map(|manager| manager.get_viewport(&mut conn, surface));
        if let Some(viewport) = viewport {
            conn.set_callback_for(viewport, |_ctx: EventCtx<State, WpViewport>| {});
        }
        let fractional = fractional_manager.map(|manager| {
            let handle = manager.get_fractional_scale(&mut conn, surface);
            state.fractional_surfaces.insert(handle.id(), surface.id());
            conn.set_callback_for(handle, fractional_scale_callback);
            handle
        });

        // 初始窗口属性。
        let requested_logical = options
            .window_attributes()
            .constrain_size(options.width(), options.height());
        let initial_logical = requested_logical;

        let title = std::ffi::CString::new(options.title())
            .unwrap_or_else(|_| std::ffi::CString::new("y901").expect("static title"));
        toplevel.set_title(&mut conn, title);
        toplevel.set_app_id(
            &mut conn,
            std::ffi::CString::new("y901").expect("static app id"),
        );
        apply_size_constraints(
            &mut conn,
            toplevel,
            options.window_attributes(),
            initial_logical,
        );
        if options.fullscreen_enabled() {
            toplevel.set_fullscreen(&mut conn, None);
        }

        // 初始 commit 触发 configure。
        conn.flush(IoMode::Blocking)
            .map_err(|error| format!("Wayland 初始 flush 失败：{error}"))?;
        surface.commit(&mut conn);
        conn.flush(IoMode::Blocking)
            .map_err(|error| format!("Wayland 初始 surface commit 失败：{error}"))?;

        // 等初始 configure；多数 compositor 在 roundtrip 前后就会给出。
        for _ in 0..10 {
            let _ = conn.blocking_roundtrip();
            conn.dispatch_events(&mut state);
            if state.configure_serial.is_some() {
                break;
            }
        }

        let configured = state.configure_serial.is_some();
        let mut logical_width = requested_logical.0;
        let mut logical_height = requested_logical.1;
        let mut initial_maximized = false;
        let mut initial_fullscreen = options.fullscreen_enabled();
        let mut lifecycle_state = PlatformLifecycleState::new();
        if let Some(serial) = state.configure_serial.take() {
            xdg_surface.ack_configure(&mut conn, serial);
            state.configure_ack_count += 1;
            if let Some(configure) = state.toplevel_configure.take() {
                if configure.width > 0 && configure.height > 0 {
                    logical_width = configure.width as u32;
                    logical_height = configure.height as u32;
                }
                initial_maximized = configure.states.maximized;
                initial_fullscreen = configure.states.fullscreen;
                for event in lifecycle_state
                    .apply_configure(configure.states)
                    .into_iter()
                    .flatten()
                {
                    state.events.push(RawEvent::Lifecycle { event });
                }
            }
        }

        let scale = state.effective_scale();
        state.scale = scale;
        let buffer_scale = if viewport.is_some() {
            1
        } else {
            state.integer_output_scale()
        };
        let (physical_width, physical_height) =
            physical_dimensions(logical_width, logical_height, scale)?;

        let font = options.font_ref().cloned().unwrap_or_default();
        let theme = options.resolved_theme(y901_ui::theme::SystemTheme::LIGHT);
        let mut fonts = WaylandFontSystem::new();
        let soft = fonts.build_soft(physical_width, physical_height, scale, &font, theme, true)?;

        if let Some(viewport) = viewport {
            viewport.set_destination(
                &mut conn,
                logical_width.min(i32::MAX as u32) as i32,
                logical_height.min(i32::MAX as u32) as i32,
            );
        }
        xdg_surface.set_window_geometry(
            &mut conn,
            0,
            0,
            logical_width.min(i32::MAX as u32) as i32,
            logical_height.min(i32::MAX as u32) as i32,
        );
        surface.set_buffer_scale(&mut conn, buffer_scale);
        conn.flush(IoMode::Blocking)
            .map_err(|error| format!("Wayland 初始 geometry flush 失败：{error}"))?;

        conn.dispatch_events(&mut state);

        let mut capabilities = state.capabilities;
        capabilities.pointer = state.pointer.is_some();
        capabilities.keyboard = state.keyboard.is_some();
        capabilities.touch = state.touch.is_some();

        let window = Self {
            conn,
            state,
            objects: ProtocolObjects {
                compositor,
                shm,
                xdg_wm_base,
                seat,
                viewporter,
                fractional_manager,
                presentation,
                text_input_manager,
                data_device_manager,
                data_device,
                outputs,
                surface,
                xdg_surface,
                toplevel,
                viewport,
                fractional,
            },
            wake,
            drop_rx,
            logical_width,
            logical_height,
            width: physical_width,
            height: physical_height,
            scale,
            buffer_scale,
            use_viewport: viewport.is_some(),
            configured,
            fullscreen: initial_fullscreen,
            maximized: initial_maximized,
            lifecycle_state,
            reported_window_state: toplevel_window_state(initial_maximized),
            terminated: false,
            forced_close: false,
            theme_mode: options.theme_mode_ref(),
            window_attributes: options.window_attributes(),
            soft,
            fonts,
            font,
            theme,
            #[cfg(feature = "a11y")]
            a11y: crate::a11y::WaylandA11y::new(options.title().to_string()),
            buffers: [None, None],
            retired_buffers: Vec::new(),
            next_buffer: 0,
            cursor_theme: CursorTheme::from_env(),
            cursor_surfaces: std::array::from_fn(|_| None),
            cursor_scale: cursor::cursor_scale(scale),
            popup_entries: Vec::new(),
            popup_next_token: 1,
            popup_next_reposition_token: 1,
            popup_repaint_hint: false,
            main_mapped: false,
            popups_created: 0,
            popup_configure_acks: 0,
            popup_frames_presented: 0,
            popup_dismissals: 0,
            popup_fallbacks: 0,
        };
        eprintln!(
            "[y901] Wayland 后端就绪：逻辑 {}x{} 物理 {}x{} scale={:.2} buffer_scale={} viewport={} seat={} pointer={} keyboard={} touch={} text_input={} data_device={} cursor_shape_protocol={}",
            logical_width,
            logical_height,
            physical_width,
            physical_height,
            scale,
            buffer_scale,
            window.use_viewport,
            capabilities.seat,
            capabilities.pointer,
            capabilities.keyboard,
            capabilities.touch,
            capabilities.text_input,
            capabilities.data_device,
            capabilities.cursor_shape_protocol,
        );
        Ok(window)
    }

    pub(crate) fn soft_mut(&mut self) -> &mut SoftBackend {
        &mut self.soft
    }

    pub(crate) fn waker(&self) -> Arc<dyn Waker> {
        Arc::clone(&self.wake) as Arc<dyn Waker>
    }

    pub(crate) fn capabilities(&self) -> WaylandCapabilities {
        let mut caps = self.state.capabilities;
        caps.pointer = self.state.pointer.is_some();
        caps.keyboard = self.state.keyboard.is_some();
        caps.touch = self.state.touch.is_some();
        caps.pointer_focused = self.state.pointer_focus;
        caps.keyboard_focused = self.state.keyboard_focus;
        caps.maximized = self.maximized;
        caps.keymap_bytes = self.state.keymap_bytes;
        caps.clipboard_mime_types = self.state.selection_mimes.len();
        caps.frames_acknowledged = self.state.frame_acknowledged;
        caps.configure_acks = self.state.configure_ack_count;
        caps.presentation_clock_id = self.state.presentation_clock_id;
        caps.presentation_presented = self.state.presentation_presented;
        caps.presentation_discarded = self.state.presentation_discarded;
        caps.presentation_last_latency_ns = self.state.presentation_last_latency_ns;
        caps.presentation_last_refresh_ns = self.state.presentation_last_refresh_ns;
        caps.presentation_last_sequence = self.state.presentation_last_sequence;
        caps.presentation_last_flags = self.state.presentation_last_flags;
        caps.cursor_shape_protocol = self.state.cursor_shape_manager.is_some();
        caps.cursor_shape = self.state.cursor_applied;
        caps.native_popups_created = self.popups_created;
        caps.native_popups_active = self.popup_entries.len().min(u32::MAX as usize) as u32;
        caps.popup_configure_acks = self.popup_configure_acks;
        caps.popup_frames_presented = self.popup_frames_presented;
        caps.native_popup_dismissals = self.popup_dismissals;
        caps.native_popup_fallbacks = self.popup_fallbacks;
        caps
    }

    fn flush(&mut self) -> Result<(), String> {
        match self.conn.flush(IoMode::NonBlocking) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(()),
            Err(error) => {
                self.fail(format!("Wayland flush 失败：{error}"));
                Err(format!("Wayland flush 失败：{error}"))
            }
        }
    }

    fn fail(&mut self, message: String) {
        eprintln!("[y901] {message}");
        self.terminated = true;
        self.forced_close = true;
        self.state.fatal_error.get_or_insert(message);
    }

    /// 应用新的逻辑尺寸与缩放，返回是否产生了 Resize。
    fn apply_logical_size(
        &mut self,
        logical_width: u32,
        logical_height: u32,
        scale: f32,
    ) -> Result<bool, String> {
        let logical_width = logical_width.max(1);
        let logical_height = logical_height.max(1);
        let scale = if scale.is_finite() && scale >= 1.0 {
            scale
        } else {
            1.0
        };
        let (physical_width, physical_height) =
            physical_dimensions(logical_width, logical_height, scale)?;
        let scale_changed = (self.scale - scale).abs() > 0.001;
        let size_changed = physical_width != self.width || physical_height != self.height;
        if (size_changed || scale_changed) && !self.popup_entries.is_empty() {
            self.destroy_all_popup_entries();
        }
        if size_changed || scale_changed {
            self.popup_repaint_hint = true;
        }
        self.logical_width = logical_width;
        self.logical_height = logical_height;
        self.scale = scale;
        self.state.scale = scale;
        self.width = physical_width;
        self.height = physical_height;
        if !self.use_viewport {
            self.buffer_scale = scale.round().max(1.0) as i32;
        }
        if scale_changed {
            self.soft = self.fonts.build_soft(
                physical_width,
                physical_height,
                scale,
                &self.font,
                self.theme,
                false,
            )?;
        } else if size_changed {
            self.soft.resize(physical_width, physical_height);
        }
        if size_changed {
            self.retire_buffers();
        }
        if let Some(viewport) = self.objects.viewport {
            viewport.set_destination(
                &mut self.conn,
                logical_width.min(i32::MAX as u32) as i32,
                logical_height.min(i32::MAX as u32) as i32,
            );
        }
        self.objects.xdg_surface.set_window_geometry(
            &mut self.conn,
            0,
            0,
            logical_width.min(i32::MAX as u32) as i32,
            logical_height.min(i32::MAX as u32) as i32,
        );
        self.objects
            .surface
            .set_buffer_scale(&mut self.conn, self.buffer_scale);
        self.flush()?;
        Ok(size_changed || scale_changed)
    }

    fn retire_buffers(&mut self) {
        for slot in &mut self.buffers {
            if let Some(buffer) = slot.take() {
                if buffer.busy {
                    self.retired_buffers.push(buffer);
                } else {
                    let mut buffer = buffer;
                    buffer.destroy(&mut self.conn);
                }
            }
        }
    }

    fn destroy_buffers(&mut self) {
        for slot in &mut self.buffers {
            if let Some(mut buffer) = slot.take() {
                buffer.destroy(&mut self.conn);
            }
        }
        for mut buffer in self.retired_buffers.drain(..) {
            buffer.destroy(&mut self.conn);
        }
    }

    fn ensure_buffers(&mut self) -> Result<(), String> {
        let stale = self.buffers.iter().any(|slot| match slot {
            Some(buffer) => !buffer.matches(self.width, self.height),
            None => false,
        });
        if stale {
            self.retire_buffers();
        }
        if self.buffers.iter().all(|slot| slot.is_some()) {
            return Ok(());
        }
        let shm = self.objects.shm;
        for index in 0..2 {
            if self.buffers[index].is_none() {
                let buffer = ShmBuffer::new(&mut self.conn, &shm, self.width, self.height)?;
                if let Some(buffer) = buffer.wl_buffer() {
                    self.conn
                        .set_callback_for(buffer, |ctx: EventCtx<State, WlBuffer>| {
                            let wl_buffer::Event::Release = ctx.event;
                            ctx.state.released.push(ctx.proxy.id());
                        });
                }
                self.buffers[index] = Some(buffer);
            }
        }
        Ok(())
    }

    fn physical_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn take_free_buffer(&mut self) -> Option<usize> {
        for offset in 0..2 {
            let index = (self.next_buffer + offset) % 2;
            if self.buffers[index]
                .as_ref()
                .is_some_and(|buffer| !buffer.busy)
            {
                self.next_buffer = (index + 1) % 2;
                return Some(index);
            }
        }
        None
    }

    fn next_popup_token(&mut self) -> u64 {
        loop {
            let token = self.popup_next_token.max(1);
            self.popup_next_token = token.wrapping_add(1).max(1);
            if self.popup_entries.iter().all(|entry| entry.token != token) {
                return token;
            }
        }
    }

    /// 在弹层表面首次 commit 前评估并发送一次 grab。
    ///
    /// 本方法只在 `xdg_popup` 创建后、首个 `wl_surface.commit` 前调用。策略
    /// 拒绝时保持既有无 grab 行为且不消费 serial；允许时才整体消费窗口 serial，
    /// 并在发送请求前登记 token 状态，确保同一 token 不会被重复 grab。
    #[allow(clippy::too_many_arguments)]
    fn request_popup_grab_before_map(
        &mut self,
        xdg_popup: XdgPopup,
        token: u64,
        layer: &NativePopupLayer,
        layer_index: usize,
        target_surface: wayrs_client::core::ObjectId,
        plan: PopupGrabPlan<'_>,
        parent_wl_surface: Option<wayrs_client::core::ObjectId>,
        parent_token: Option<u64>,
    ) {
        let parent = match parent_token {
            None => PopupGrabParent::Main,
            Some(parent_token) => {
                let record = self.state.popup_tokens.get(&parent_token).copied();
                let grabbing = record.is_some_and(|record| record.grab_serial.is_some());
                let topmost_grabbing = grabbing
                    && self
                        .popup_entries
                        .iter()
                        .position(|entry| entry.token == parent_token)
                        .is_some_and(|parent_index| {
                            self.popup_entries[parent_index + 1..].iter().all(|entry| {
                                self.state
                                    .popup_tokens
                                    .get(&entry.token)
                                    .is_none_or(|record| record.grab_serial.is_none())
                            })
                        });
                PopupGrabParent::Popup {
                    active: record.is_some() && !self.state.popup_done.contains(&parent_token),
                    surface_matches: record
                        .is_some_and(|record| Some(record.surface) == parent_wl_surface),
                    grabbing,
                    topmost_grabbing,
                }
            }
        };
        let decision = decide_popup_grab(PopupGrabPolicy {
            plan_generation: plan.generation,
            token_record: self.state.popup_tokens.get(&token).copied(),
            target_surface,
            layers: plan.layers,
            target_index: layer_index,
            has_overlay: plan.has_overlay,
            modal_present: false,
            focus_owner: plan.focus_owner,
            target_layer_id: &layer.id,
            parent,
            another_popup_grabbing: parent_token.is_none() && self.state.has_grabbing_popup(),
            seat_available: self.objects.seat.is_some() && self.state.capabilities.seat,
            serial: self.state.grab_input_serial,
            mapped: false,
        });
        let Some(seat) = self.objects.seat else {
            return;
        };
        let Some(serial) = apply_popup_grab_decision(&mut self.state, token, decision) else {
            return;
        };
        xdg_popup.grab(&mut self.conn, seat, serial);
    }

    #[allow(clippy::too_many_arguments)]
    fn create_popup_entry(
        &mut self,
        layer: &NativePopupLayer,
        layer_index: usize,
        placement: PopupPlacement,
        parent_xdg_surface: XdgSurface,
        parent_surface: wayrs_client::core::ObjectId,
        parent_wl_surface: Option<wayrs_client::core::ObjectId>,
        parent_token: Option<u64>,
        parent_logical: (u32, u32),
        grab_plan: PopupGrabPlan<'_>,
    ) -> Result<PopupEntry, String> {
        if parent_xdg_surface.id() != parent_surface {
            return Err("Wayland 弹层父表面标识不一致".to_string());
        }
        let soft = self.fonts.build_soft(
            placement.physical_width,
            placement.physical_height,
            self.scale,
            &self.font,
            self.theme,
            false,
        )?;

        let compositor = self.objects.compositor;
        let xdg_wm_base = self.objects.xdg_wm_base;
        let viewporter = self.objects.viewporter;
        let buffer_scale = if viewporter.is_some() {
            1
        } else {
            self.buffer_scale
        };
        let logical_width = placement.logical_width as i32;
        let logical_height = placement.logical_height as i32;

        let surface = compositor.create_surface(&mut self.conn);
        let xdg_surface = xdg_wm_base.get_xdg_surface(&mut self.conn, surface);
        let positioner = xdg_wm_base.create_positioner(&mut self.conn);
        configure_popup_positioner(positioner, &mut self.conn, &placement, parent_logical);
        let xdg_popup = xdg_surface.get_popup(&mut self.conn, Some(parent_xdg_surface), positioner);
        positioner.destroy(&mut self.conn);

        let viewport = viewporter.map(|manager| {
            let viewport = manager.get_viewport(&mut self.conn, surface);
            viewport.set_destination(&mut self.conn, logical_width, logical_height);
            self.conn
                .set_callback_for(viewport, |_ctx: EventCtx<State, WpViewport>| {});
            viewport
        });
        let fractional = self.objects.fractional_manager.map(|manager| {
            let handle = manager.get_fractional_scale(&mut self.conn, surface);
            self.state
                .fractional_surfaces
                .insert(handle.id(), surface.id());
            self.conn
                .set_callback_for(handle, fractional_scale_callback);
            handle
        });
        xdg_surface.set_window_geometry(&mut self.conn, 0, 0, logical_width, logical_height);
        surface.set_buffer_scale(&mut self.conn, buffer_scale);

        let token = self.next_popup_token();
        self.conn.set_callback_for(surface, popup_surface_callback);
        self.conn
            .set_callback_for(xdg_surface, popup_xdg_surface_callback);
        self.conn
            .set_callback_for(xdg_popup, popup_xdg_popup_callback);
        self.state
            .popup_xdg_surfaces
            .insert(xdg_surface.id(), token);
        self.state.popup_xdg_popups.insert(xdg_popup.id(), token);
        self.state.popup_surface_origins.insert(
            surface.id(),
            PopupOrigin {
                x: layer.rect.x,
                y: layer.rect.y,
                scale: self.scale,
            },
        );
        self.state.popup_tokens.insert(
            token,
            PopupTokenRecord {
                generation: grab_plan.generation,
                surface: surface.id(),
                grab_serial: None,
            },
        );
        self.request_popup_grab_before_map(
            xdg_popup,
            token,
            layer,
            layer_index,
            surface.id(),
            grab_plan,
            parent_wl_surface,
            parent_token,
        );
        surface.commit(&mut self.conn);
        self.popups_created = self.popups_created.saturating_add(1);

        Ok(PopupEntry {
            token,
            id: layer.id.clone(),
            surface,
            xdg_surface,
            xdg_popup,
            parent_surface,
            viewport,
            fractional,
            soft,
            buffers: [None, None],
            retired_buffers: Vec::new(),
            next_buffer: 0,
            rect: layer.rect,
            anchor: layer.anchor,
            logical_width: placement.logical_width,
            logical_height: placement.logical_height,
            physical_width: placement.physical_width,
            physical_height: placement.physical_height,
            scale: self.scale,
            parent_logical,
            placement,
            configured: false,
            presented_once: false,
            needs_repaint: false,
            #[cfg(feature = "a11y")]
            a11y: Some(crate::a11y::NativePopupA11y::new()),
        })
    }

    /// 对已映射且尺寸未变的 `xdg_popup` 发起原地重定位。
    ///
    /// `xdg_popup.reposition` 自 xdg-shell v3 起可用；旧 compositor 或仍在等待
    /// 首帧的弹层由调用方回退为销毁重建，避免在未映射表面发送非法请求。
    fn reposition_popup_entry(
        &mut self,
        index: usize,
        layer: &NativePopupLayer,
        placement: PopupPlacement,
        parent_logical: (u32, u32),
        parent_surface: wayrs_client::core::ObjectId,
    ) -> Result<(), String> {
        let (xdg_popup, surface) = {
            let entry = self
                .popup_entries
                .get(index)
                .ok_or_else(|| "Wayland 弹层索引无效".to_string())?;
            if entry.parent_surface != parent_surface {
                return Err("Wayland 弹层不能原地更换父表面".to_string());
            }
            if entry.xdg_popup.version() < 3 || !entry.configured || !entry.presented_once {
                return Err("Wayland 弹层当前状态不可重定位".to_string());
            }
            (entry.xdg_popup, entry.surface.id())
        };
        let positioner = self.objects.xdg_wm_base.create_positioner(&mut self.conn);
        configure_popup_positioner(positioner, &mut self.conn, &placement, parent_logical);
        let reposition_token = self.popup_next_reposition_token.max(1);
        self.popup_next_reposition_token = reposition_token.wrapping_add(1).max(1);
        xdg_popup.reposition(&mut self.conn, positioner, reposition_token);
        positioner.destroy(&mut self.conn);

        let entry = &mut self.popup_entries[index];
        entry.rect = layer.rect;
        entry.anchor = layer.anchor;
        entry.parent_logical = parent_logical;
        entry.placement = placement;
        if let Some(origin) = self.state.popup_surface_origins.get_mut(&surface) {
            origin.x = layer.rect.x;
            origin.y = layer.rect.y;
        }
        Ok(())
    }

    /// 原生弹层获得独立 fractional/output scale 后原地重建软渲染目标。
    ///
    /// 表面、`xdg_surface`、`xdg_popup` 与 configure 状态保持不变；只更新逻辑
    /// 尺寸对应的物理像素缓冲、字体缩放与 `buffer_scale`（无 viewporter 时）。
    /// 旧缓冲由 `ensure_popup_buffers` 依据尺寸变化退休或销毁。
    fn rescale_popup_entry(&mut self, index: usize, target_scale: f32) -> Result<(), String> {
        let scale = if target_scale.is_finite() && target_scale >= 1.0 {
            target_scale
        } else {
            1.0
        };
        let (logical_width, logical_height) = {
            let entry = &self.popup_entries[index];
            (entry.logical_width, entry.logical_height)
        };
        let (physical_width, physical_height) =
            physical_dimensions(logical_width, logical_height, scale)?;
        let soft = self.fonts.build_soft(
            physical_width,
            physical_height,
            scale,
            &self.font,
            self.theme,
            false,
        )?;
        let entry = &mut self.popup_entries[index];
        entry.soft = soft;
        entry.scale = scale;
        entry.physical_width = physical_width;
        entry.physical_height = physical_height;
        entry.needs_repaint = true;
        if entry.viewport.is_none() {
            let buffer_scale = scale.round().max(1.0) as i32;
            entry.surface.set_buffer_scale(&mut self.conn, buffer_scale);
        }
        Ok(())
    }

    fn destroy_popup_entry(&mut self, mut entry: PopupEntry) {
        cancel_touch_contacts_for_surface(&mut self.state, entry.surface.id());
        clear_pointer_focus_for_surface(&mut self.state, entry.surface.id());
        self.state.popup_surface_origins.remove(&entry.surface.id());
        self.state
            .popup_xdg_surfaces
            .remove(&entry.xdg_surface.id());
        self.state.popup_xdg_popups.remove(&entry.xdg_popup.id());
        self.state.popup_configures.remove(&entry.token);
        self.state.popup_configure_serials.remove(&entry.token);
        self.state.popup_done.remove(&entry.token);
        self.state.popup_tokens.remove(&entry.token);
        self.state
            .popup_fractional_scales
            .remove(&entry.surface.id());
        self.state.popup_surface_outputs.remove(&entry.surface.id());
        if self.state.keyboard_surface == Some(entry.surface.id()) {
            self.state.keyboard_surface = None;
        }
        if self.state.text_input_surface == Some(entry.surface.id()) {
            self.state.text_input_surface = None;
        }

        entry.xdg_popup.destroy(&mut self.conn);
        if let Some(fractional) = entry.fractional.take() {
            self.state.fractional_surfaces.remove(&fractional.id());
            fractional.destroy(&mut self.conn);
        }
        if let Some(viewport) = entry.viewport.take() {
            viewport.destroy(&mut self.conn);
        }
        entry.xdg_surface.destroy(&mut self.conn);
        entry.surface.destroy(&mut self.conn);
        for buffer in entry.buffers.iter_mut().flatten() {
            buffer.destroy(&mut self.conn);
        }
        for buffer in &mut entry.retired_buffers {
            buffer.destroy(&mut self.conn);
        }
    }

    fn destroy_all_popup_entries(&mut self) {
        while let Some(entry) = self.popup_entries.pop() {
            self.destroy_popup_entry(entry);
        }
        self.state.popup_surface_origins.clear();
        self.state.popup_xdg_surfaces.clear();
        self.state.popup_xdg_popups.clear();
        self.state.popup_configures.clear();
        self.state.popup_configure_serials.clear();
        self.state.popup_done.clear();
        self.state.popup_tokens.clear();
        self.state.popup_fractional_scales.clear();
        self.state.popup_surface_outputs.clear();
    }

    fn apply_popup_dismissals(&mut self, tree: &mut UiTree) -> usize {
        let close_all = std::mem::take(&mut self.state.dismiss_native_popups);
        let done = std::mem::take(&mut self.state.popup_done);
        if !close_all && done.is_empty() {
            return 0;
        }

        let mut closed = 0usize;
        if close_all {
            closed = tree.close_native_popups();
        } else {
            let ids: Vec<String> = self
                .popup_entries
                .iter()
                .rev()
                .filter(|entry| done.contains(&entry.token))
                .map(|entry| entry.id.clone())
                .collect();
            for id in ids {
                if tree.close_popup(&id) {
                    closed += 1;
                }
            }
        }
        if closed > 0 {
            self.popup_dismissals = self.popup_dismissals.saturating_add(closed as u64);
            tree.invalidate_all();
        }
        closed
    }

    fn fallback_native_popups(&mut self, tree: &mut UiTree, error: String) {
        eprintln!("[y901] Wayland 原生弹层不可用，回退窗口内 Overlay：{error}");
        self.popup_fallbacks = self.popup_fallbacks.saturating_add(1);
        self.destroy_all_popup_entries();
        tree.set_popup_hosting(PopupHosting::InWindow);
        tree.invalidate_all();
    }

    fn sync_native_popups(
        &mut self,
        tree: &mut UiTree,
        plan: &NativePopupPlan,
        force_repaint: bool,
    ) -> Result<PopupSyncResult, String> {
        let (generation, layers, focus_owner, has_overlay) = match plan {
            NativePopupPlan::NoStack
            | NativePopupPlan::NoSurface { .. }
            | NativePopupPlan::Modal { .. } => {
                if !self.popup_entries.is_empty() {
                    self.destroy_all_popup_entries();
                }
                return Ok(PopupSyncResult {
                    presented: false,
                    retry: false,
                });
            }
            NativePopupPlan::FailClosed { reason } => return Err((*reason).to_string()),
            NativePopupPlan::Surfaces {
                generation,
                layers,
                focus_owner,
                has_overlay,
            } => (*generation, layers, focus_owner, *has_overlay),
        };

        let main_logical = (self.logical_width, self.logical_height);
        let (parents, placements) = plan_popup_stack_geometry(layers, main_logical, self.scale)?;

        let mut prefix = 0usize;
        while prefix < self.popup_entries.len() && prefix < layers.len() {
            let layer = &layers[prefix];
            let placement = placements[prefix];
            let (parent_surface, parent_logical) = match parents[prefix] {
                None => (self.objects.xdg_surface.id(), main_logical),
                Some(parent_index) => {
                    let parent = self
                        .popup_entries
                        .get(parent_index)
                        .ok_or_else(|| "Wayland 弹层父表面缺失".to_string())?;
                    (
                        parent.xdg_surface.id(),
                        (
                            placements[parent_index].logical_width,
                            placements[parent_index].logical_height,
                        ),
                    )
                }
            };
            let entry = &self.popup_entries[prefix];
            let same_parent = entry.parent_surface == parent_surface;
            if entry.matches_layer(layer, placement, parent_surface, parent_logical) {
                prefix += 1;
                continue;
            }
            let same_logical_size = entry.logical_width == placement.logical_width
                && entry.logical_height == placement.logical_height;
            if can_reposition_popup_geometry(
                entry.xdg_popup.version(),
                entry.configured,
                entry.presented_once,
                same_parent,
                entry.id == layer.id,
                same_logical_size,
                true,
            ) {
                prefix += 1;
                continue;
            }
            break;
        }
        while self.popup_entries.len() > prefix {
            let entry = self.popup_entries.pop().expect("popup entry exists");
            self.destroy_popup_entry(entry);
        }
        for index in 0..prefix {
            let parent_logical = match parents[index] {
                None => main_logical,
                Some(parent_index) => (
                    placements[parent_index].logical_width,
                    placements[parent_index].logical_height,
                ),
            };
            let parent_surface = match parents[index] {
                None => self.objects.xdg_surface.id(),
                Some(parent_index) => self
                    .popup_entries
                    .get(parent_index)
                    .ok_or_else(|| "Wayland 弹层父表面缺失".to_string())?
                    .xdg_surface
                    .id(),
            };
            if !self.popup_entries[index].matches_layer(
                &layers[index],
                placements[index],
                parent_surface,
                parent_logical,
            ) {
                self.reposition_popup_entry(
                    index,
                    &layers[index],
                    placements[index],
                    parent_logical,
                    parent_surface,
                )?;
            }
        }
        let mut nested_parent_unmapped = false;
        for index in prefix..layers.len() {
            let layer = &layers[index];
            let (
                parent_xdg_surface,
                parent_surface,
                parent_wl_surface,
                parent_token,
                parent_logical,
            ) = match parents[index] {
                None => {
                    if !self.main_mapped {
                        nested_parent_unmapped = true;
                        break;
                    }
                    (
                        self.objects.xdg_surface,
                        self.objects.xdg_surface.id(),
                        None,
                        None,
                        main_logical,
                    )
                }
                Some(parent_index) => {
                    let parent = self
                        .popup_entries
                        .get(parent_index)
                        .ok_or_else(|| "Wayland 弹层父表面尚未创建".to_string())?;
                    if !parent.configured || !parent.presented_once {
                        nested_parent_unmapped = true;
                        break;
                    }
                    (
                        parent.xdg_surface,
                        parent.xdg_surface.id(),
                        Some(parent.surface.id()),
                        Some(parent.token),
                        (parent.logical_width, parent.logical_height),
                    )
                }
            };
            let entry = self.create_popup_entry(
                layer,
                index,
                placements[index],
                parent_xdg_surface,
                parent_surface,
                parent_wl_surface,
                parent_token,
                parent_logical,
                PopupGrabPlan {
                    generation,
                    layers,
                    focus_owner,
                    has_overlay,
                },
            )?;
            self.popup_entries.push(entry);
        }
        for index in 0..self.popup_entries.len() {
            let surface = self.popup_entries[index].surface.id();
            let desired_scale = self.state.popup_surface_scale(surface, self.scale);
            if (self.popup_entries[index].scale - desired_scale).abs() > 0.001 {
                self.rescale_popup_entry(index, desired_scale)?;
            }
        }

        for index in 0..self.popup_entries.len() {
            let token = self.popup_entries[index].token;
            let serial = self.state.popup_configure_serials.get(&token).copied();
            let configure = self.state.popup_configures.get(&token).copied();
            let (Some(serial), Some(configure)) = (serial, configure) else {
                continue;
            };
            let requested_width = self.popup_entries[index].logical_width as i32;
            let requested_height = self.popup_entries[index].logical_height as i32;
            if configure.width != requested_width || configure.height != requested_height {
                return Err(format!(
                    "Wayland xdg_popup.configure 尺寸不匹配：请求 {}x{}，compositor 返回 {}x{}",
                    requested_width, requested_height, configure.width, configure.height
                ));
            }
            let configured_origin = PopupOrigin {
                x: configure.x as f32 * self.scale,
                y: configure.y as f32 * self.scale,
                scale: self.scale,
            };
            if !configured_origin.is_valid() {
                return Err("Wayland xdg_popup.configure 位置无效".to_string());
            }
            let entry = &mut self.popup_entries[index];
            entry.xdg_surface.ack_configure(&mut self.conn, serial);
            self.state.popup_configure_serials.remove(&token);
            self.state.popup_configures.remove(&token);
            entry.configured = true;
            entry.needs_repaint = true;
            self.popup_configure_acks = self.popup_configure_acks.saturating_add(1);
        }

        let shm = self.objects.shm;
        let mut presented = false;
        let mut retry = nested_parent_unmapped;
        for index in 0..self.popup_entries.len() {
            let should_render = {
                let entry = &self.popup_entries[index];
                entry.configured && (force_repaint || entry.needs_repaint)
            };
            if !should_render {
                continue;
            }
            ensure_popup_buffers(&mut self.conn, &shm, &mut self.popup_entries[index])?;
            let Some(buffer_index) = take_popup_free_buffer(&mut self.popup_entries[index]) else {
                self.popup_entries[index].needs_repaint = true;
                retry = true;
                continue;
            };

            let entry = &mut self.popup_entries[index];
            entry.soft.begin_frame();
            entry.soft.clear();
            let id = entry.id.clone();
            if !tree.render_native_popup_with_metrics(&id, &mut entry.soft, &self.soft) {
                return Err(format!("Wayland 原生弹层不可渲染：{id}"));
            }
            let (physical_width, physical_height) = (entry.physical_width, entry.physical_height);
            let pixels = entry.soft.pixels();
            let buffer = entry.buffers[buffer_index]
                .as_mut()
                .ok_or_else(|| "Wayland 弹层 buffer 槽位为空".to_string())?;
            buffer.copy_from(pixels)?;
            buffer.mark_busy();
            let wl_buffer = buffer
                .wl_buffer()
                .ok_or_else(|| "Wayland 弹层 wl_buffer 已销毁".to_string())?;
            entry.surface.attach(&mut self.conn, Some(wl_buffer), 0, 0);
            entry.surface.damage_buffer(
                &mut self.conn,
                0,
                0,
                physical_width.min(i32::MAX as u32) as i32,
                physical_height.min(i32::MAX as u32) as i32,
            );
            entry.surface.commit(&mut self.conn);
            entry.needs_repaint = false;
            entry.presented_once = true;
            self.popup_frames_presented = self.popup_frames_presented.saturating_add(1);
            presented = true;
        }

        Ok(PopupSyncResult { presented, retry })
    }

    fn apply_clipboard_commands(&mut self) {
        let Some(bridge) = self.state.clipboard.as_ref().map(Arc::clone) else {
            return;
        };
        let Some(command) = bridge.take_pending_set() else {
            return;
        };
        let (Some(manager), Some(device)) =
            (self.objects.data_device_manager, self.objects.data_device)
        else {
            bridge.fail_set(
                command.generation,
                "Wayland 剪贴板不可写：wl_data_device 不可用".to_string(),
            );
            return;
        };

        let source = manager.create_data_source(&mut self.conn);
        self.conn.set_callback_for(source, data_source_callback);
        for mime in crate::clipboard::CLIPBOARD_MIME_TYPES {
            source.offer(
                &mut self.conn,
                std::ffi::CString::new(mime).expect("static clipboard mime"),
            );
        }
        device.set_selection(&mut self.conn, Some(source), command.serial);
        self.state.clipboard_sources.insert(
            source.id(),
            OwnedClipboardSource {
                source,
                text: command.text,
                generation: command.generation,
            },
        );
    }

    fn start_pending_clipboard_fetch(&mut self) {
        let Some(bridge) = self.state.clipboard.as_ref().map(Arc::clone) else {
            return;
        };
        let Some(request) = bridge.request_fetch() else {
            return;
        };
        let Some(offer) = self.state.selection_offer else {
            bridge.finish_remote_read(
                request.generation,
                Err("Wayland selection offer 已失效".to_string()),
            );
            return;
        };
        let Ok(mime) = std::ffi::CString::new(request.mime) else {
            bridge.finish_remote_read(
                request.generation,
                Err("Wayland selection MIME 含 NUL 字节".to_string()),
            );
            return;
        };
        match create_pipe() {
            Ok((read_fd, write_fd)) => {
                offer.receive(&mut self.conn, mime, write_fd);
                crate::clipboard::spawn_remote_read(read_fd, bridge, request.generation);
            }
            Err(error) => {
                bridge.finish_remote_read(
                    request.generation,
                    Err(format!("创建 Wayland 剪贴板读取 pipe 失败：{error}")),
                );
            }
        }
    }

    fn destroy_clipboard_sources(&mut self) {
        for (_, entry) in self.state.clipboard_sources.drain() {
            entry.source.destroy(&mut self.conn);
        }
    }

    fn process_state(&mut self) -> Vec<RawEvent> {
        self.apply_clipboard_commands();

        let mut raws = std::mem::take(&mut self.state.events);

        while let Ok(message) = self.drop_rx.try_recv() {
            match message {
                DropWorkerMessage::Ready { token, paths, x, y } => {
                    if let Some(pending) = self.state.pending_drop_offers.remove(&token) {
                        if pending.finish_on_success {
                            pending.offer.finish(&mut self.conn);
                        }
                        pending.offer.destroy(&mut self.conn);
                        raws.push(RawEvent::FileDrop {
                            paths,
                            files: Vec::new(),
                            x,
                            y,
                        });
                    }
                }
                DropWorkerMessage::Failed { token, reason } => {
                    if let Some(pending) = self.state.pending_drop_offers.remove(&token) {
                        pending.offer.destroy(&mut self.conn);
                    }
                    eprintln!("[y901] Wayland 拖放已拒绝：{reason}");
                }
            }
        }

        // 释放的 buffer 变为可复用。
        let released = std::mem::take(&mut self.state.released);
        let mut popup_retry = false;
        for id in released {
            let mut matched = false;
            for buffer in self.buffers.iter_mut().flatten() {
                if buffer
                    .wl_buffer()
                    .is_some_and(|wl_buffer| wl_buffer.id() == id)
                {
                    buffer.mark_released();
                    matched = true;
                }
            }
            if matched {
                continue;
            }
            if let Some(index) = self.retired_buffers.iter().position(|buffer| {
                buffer
                    .wl_buffer()
                    .is_some_and(|wl_buffer| wl_buffer.id() == id)
            }) {
                let mut buffer = self.retired_buffers.swap_remove(index);
                buffer.destroy(&mut self.conn);
                continue;
            }
            for entry in &mut self.popup_entries {
                for buffer in entry.buffers.iter_mut().flatten() {
                    if buffer
                        .wl_buffer()
                        .is_some_and(|wl_buffer| wl_buffer.id() == id)
                    {
                        buffer.mark_released();
                        matched = true;
                        popup_retry |= entry.needs_repaint;
                    }
                }
                if matched {
                    break;
                }
            }
            if matched {
                continue;
            }
            let conn = &mut self.conn;
            for entry in &mut self.popup_entries {
                if let Some(index) = entry.retired_buffers.iter().position(|buffer| {
                    buffer
                        .wl_buffer()
                        .is_some_and(|wl_buffer| wl_buffer.id() == id)
                }) {
                    let mut buffer = entry.retired_buffers.swap_remove(index);
                    buffer.destroy(conn);
                    break;
                }
            }
        }
        if popup_retry {
            self.popup_repaint_hint = true;
        }

        // xdg configure：ack 并应用最终尺寸/状态。
        if let Some(serial) = self.state.configure_serial.take() {
            self.objects
                .xdg_surface
                .ack_configure(&mut self.conn, serial);
            self.state.configure_ack_count += 1;
            self.configured = true;
            let toplevel = self.state.toplevel_configure.take();
            let mut logical = (self.logical_width, self.logical_height);
            let mut lifecycle_events = [None, None];
            if let Some(configure) = toplevel {
                if configure.width > 0 && configure.height > 0 {
                    logical = (configure.width as u32, configure.height as u32);
                }
                self.maximized = configure.states.maximized;
                self.fullscreen = configure.states.fullscreen;
                lifecycle_events = self.lifecycle_state.apply_configure(configure.states);
            }
            let reported = toplevel_window_state(self.maximized);
            let state_changed = reported != self.reported_window_state;
            if state_changed {
                self.reported_window_state = reported;
            }
            let scale = self.state.effective_scale();
            let previous_scale = self.scale;
            match self.apply_logical_size(logical.0, logical.1, scale) {
                Ok(changed) => {
                    if (self.scale - previous_scale).abs() > 0.001 {
                        raws.push(RawEvent::Window {
                            event: WindowEvent::ScaleChanged(self.scale),
                        });
                    }
                    if changed {
                        raws.push(RawEvent::Resize {
                            w: self.width,
                            h: self.height,
                        });
                    }
                }
                Err(error) => {
                    self.fail(format!("Wayland configure 应用失败：{error}"));
                }
            }
            if state_changed {
                raws.push(RawEvent::Window {
                    event: WindowEvent::StateChanged(reported),
                });
            }
            for event in lifecycle_events.into_iter().flatten() {
                raws.push(RawEvent::Lifecycle { event });
            }
        } else {
            // scale 可能在 configure 之外变化（fractional/output）。
            let scale = self.state.effective_scale();
            if (scale - self.scale).abs() > 0.001 {
                let logical = (self.logical_width, self.logical_height);
                match self.apply_logical_size(logical.0, logical.1, scale) {
                    Ok(_) => {
                        raws.push(RawEvent::Window {
                            event: WindowEvent::ScaleChanged(scale),
                        });
                        raws.push(RawEvent::Resize {
                            w: self.width,
                            h: self.height,
                        });
                    }
                    Err(error) => {
                        self.fail(format!("Wayland scale 应用失败：{error}"));
                    }
                }
            }
        }

        if self.state.close_requested {
            self.state.close_requested = false;
            raws.push(RawEvent::Close);
        }

        if let Some(error) = self.state.fatal_error.take() {
            self.fail(error);
        }

        if std::mem::take(&mut self.state.popup_event_seen) {
            self.popup_repaint_hint = true;
        }
        if self.state.dismiss_native_popups || !self.state.popup_done.is_empty() {
            self.popup_repaint_hint = true;
        }

        self.start_pending_clipboard_fetch();
        let _ = self.flush();
        raws
    }

    fn next_repeat_due(&self) -> Option<Instant> {
        self.state
            .repeat
            .filter(|repeat| repeat.rate_hz > 0)
            .map(|repeat| repeat.next_at)
    }

    fn emit_due_repeats(&mut self, now: Instant, out: &mut Vec<RawEvent>) {
        emit_repeat(&mut self.state, now, out);
    }
    fn destroy_cursor_surfaces(&mut self) {
        for slot in &mut self.cursor_surfaces {
            if let Some(mut cursor) = slot.take() {
                cursor.surface.destroy(&mut self.conn);
                cursor.buffer.destroy(&mut self.conn);
            }
        }
    }

    fn sync_cursor_scale(&mut self) {
        let target_scale = cursor::cursor_scale(self.state.pointer_cursor_scale(self.scale));
        if self.cursor_scale == target_scale {
            return;
        }
        self.cursor_scale = target_scale;
        if self.state.cursor_shape_device.is_some() {
            // compositor 管理的枚举光标由服务端按输出缩放绘制，不需要重建
            // 客户端 `wl_shm` 光标表面。
            return;
        }
        if self.state.pointer_focus {
            if let (Some(pointer), Some(serial)) =
                (self.state.pointer, self.state.pointer_enter_serial)
            {
                pointer.set_cursor(&mut self.conn, serial, None, 0, 0);
            }
        }
        self.destroy_cursor_surfaces();
        self.state.cursor_applied = None;
        self.state.cursor_error_shape = None;
    }

    fn create_cursor_surface(
        &mut self,
        image: &cursor::CursorImage,
        params: cursor::CursorSurfaceParams,
    ) -> Result<CursorSurface, String> {
        let surface = self.objects.compositor.create_surface(&mut self.conn);
        let mut buffer =
            match ShmBuffer::new(&mut self.conn, &self.objects.shm, image.width, image.height) {
                Ok(buffer) => buffer,
                Err(error) => {
                    surface.destroy(&mut self.conn);
                    return Err(error);
                }
            };
        if let Err(error) = buffer.copy_from(&image.pixels) {
            buffer.destroy(&mut self.conn);
            surface.destroy(&mut self.conn);
            return Err(error);
        }
        surface.set_buffer_scale(&mut self.conn, params.buffer_scale);
        surface.attach(&mut self.conn, buffer.wl_buffer(), 0, 0);
        surface.damage_buffer(
            &mut self.conn,
            0,
            0,
            image.width.min(i32::MAX as u32) as i32,
            image.height.min(i32::MAX as u32) as i32,
        );
        surface.commit(&mut self.conn);
        Ok(CursorSurface {
            surface,
            buffer,
            hotspot_x: params.hotspot_x,
            hotspot_y: params.hotspot_y,
        })
    }

    fn apply_cursor(&mut self, tree: &mut UiTree) {
        if self.terminated {
            return;
        }
        self.sync_cursor_scale();
        if !self.state.pointer_focus {
            return;
        }
        let (Some(pointer), Some(serial), Some((x, y))) = (
            self.state.pointer,
            self.state.pointer_enter_serial,
            self.state.last_pointer,
        ) else {
            return;
        };
        let shape = tree.cursor_at(Pos::new(x, y));
        if let Some(device) = self.state.cursor_shape_device {
            if self.state.cursor_applied == Some(shape) {
                return;
            }
            device.set_shape(&mut self.conn, serial, cursor::protocol_cursor_shape(shape));
            self.state.cursor_applied = Some(shape);
            return;
        }
        let index = cursor::cursor_index(shape);
        if self.state.cursor_error_shape == Some(shape) {
            return;
        }
        if self.state.cursor_applied == Some(shape) && self.cursor_surfaces[index].is_some() {
            return;
        }
        if self.cursor_surfaces[index].is_none() {
            let logical_size = self.cursor_theme.logical_size();
            let requested_size = logical_size.saturating_mul(self.cursor_scale);
            let image = self.cursor_theme.image(shape, requested_size).clone();
            let params = cursor::cursor_surface_params(&image, logical_size, self.cursor_scale);
            match self.create_cursor_surface(&image, params) {
                Ok(surface) => self.cursor_surfaces[index] = Some(surface),
                Err(error) => {
                    eprintln!(
                        "[y901] Wayland 创建 {shape:?} 光标表面失败，保持上一个光标：{error}"
                    );
                    self.state.cursor_error_shape = Some(shape);
                    return;
                }
            }
        }
        let Some(surface) = self.cursor_surfaces[index].as_ref() else {
            return;
        };
        let (cursor_surface, hotspot_x, hotspot_y) =
            (surface.surface, surface.hotspot_x, surface.hotspot_y);
        pointer.set_cursor(
            &mut self.conn,
            serial,
            Some(cursor_surface),
            hotspot_x,
            hotspot_y,
        );
        self.state.cursor_applied = Some(shape);
    }

    #[cfg(feature = "a11y")]
    fn pump_a11y(&mut self, tree: &mut UiTree) {
        let snapshot = tree.snapshot();
        let mut native_ids = HashSet::new();
        let mut popup_requests = Vec::new();
        for entry in &mut self.popup_entries {
            let popup_root = crate::a11y::native_popup_snapshot(
                &snapshot,
                &entry.id,
                entry.physical_width,
                entry.physical_height,
            );
            let focused = self.state.keyboard_focus
                && self.state.keyboard_surface == Some(entry.surface.id());
            if let Some(adapter) = entry.a11y.as_mut() {
                if adapter.synchronize(
                    popup_root,
                    entry.physical_width,
                    entry.physical_height,
                    focused,
                ) {
                    native_ids.insert(entry.id.clone());
                }
                for request in adapter.poll_actions() {
                    popup_requests.push((adapter.y901_of(request.target_node), request));
                }
            }
        }
        let main_root = crate::a11y::main_snapshot_without_native_popups(snapshot, &native_ids);
        let main_focused = self.state.keyboard_focus
            && self.state.surface_id.is_some()
            && self.state.keyboard_surface == self.state.surface_id;
        let (width, height) = self.physical_size();
        self.a11y
            .pump_root(tree, main_root, width, height, main_focused);
        for (id, request) in popup_requests {
            crate::a11y::dispatch_one_a11y_request(tree, id, request);
        }
    }

    fn render_main_surface(&mut self, tree: &mut UiTree) -> Result<RenderOutcome, String> {
        self.ensure_buffers()?;
        let Some(index) = self.take_free_buffer() else {
            return Ok(RenderOutcome::RetryScheduled {
                after: Duration::from_millis(4),
            });
        };

        tree.invalidate_all();
        self.soft.clear();
        tree.render(&mut self.soft);

        let (width, height) = (self.soft.width(), self.soft.height());
        let pixels = self.soft.pixels();
        let buffer = self.buffers[index]
            .as_mut()
            .ok_or_else(|| "Wayland buffer 槽位为空".to_string())?;
        buffer.copy_from(pixels)?;
        buffer.mark_busy();
        let wl_buffer = buffer
            .wl_buffer()
            .ok_or_else(|| "Wayland wl_buffer 已销毁".to_string())?;

        self.objects
            .surface
            .attach(&mut self.conn, Some(wl_buffer), 0, 0);
        self.objects.surface.damage_buffer(
            &mut self.conn,
            0,
            0,
            width.min(i32::MAX as u32) as i32,
            height.min(i32::MAX as u32) as i32,
        );
        let callback = self.objects.surface.frame(&mut self.conn);
        self.conn
            .set_callback_for(callback, |ctx: EventCtx<State, WlCallback>| {
                let wl_callback::Event::Done(_) = ctx.event;
                ctx.state.frame_acknowledged = ctx.state.frame_acknowledged.saturating_add(1);
            });
        if let Some(presentation) = self.objects.presentation {
            if self.state.presentation_pending.len() < MAX_PENDING_PRESENTATION_FEEDBACK {
                let submitted = self
                    .state
                    .presentation_clock_id
                    .and_then(presentation_clock_now_ns);
                let feedback = presentation.feedback(&mut self.conn, self.objects.surface);
                self.state
                    .presentation_pending
                    .insert(feedback.id(), submitted);
                self.conn
                    .set_callback_for(feedback, presentation_feedback_callback);
            }
        }
        self.objects.surface.commit(&mut self.conn);
        Ok(RenderOutcome::Presented)
    }
}

impl WindowBackend for WaylandWindow {
    fn debug_waker(&self) -> Option<Arc<dyn Waker>> {
        Some(self.waker())
    }

    fn wait_events(&mut self, wait_ms: u32) -> Option<Vec<RawEvent>> {
        if self.terminated {
            return Some(Vec::new());
        }
        let mut early = self.process_state();
        if !early.is_empty() || self.popup_repaint_hint {
            return Some(early);
        }

        let now = Instant::now();
        if let Some(due) = self.next_repeat_due() {
            if due <= now {
                self.emit_due_repeats(now, &mut early);
                if !early.is_empty() {
                    return Some(early);
                }
            }
        }

        // 计算本次 poll 超时：wait_ms 与键盘重复截止取较小值。
        let mut timeout_ms = wait_ms;
        if let Some(due) = self.next_repeat_due() {
            let until = due.saturating_duration_since(Instant::now());
            let cap = until.as_millis().min(u32::MAX as u128) as u32;
            timeout_ms = timeout_ms.min(cap);
        }

        let (wake_read, _) = self.wake.as_raw_fds();
        let conn_fd = self.conn.as_raw_fd();
        let mut fds = [
            libc::pollfd {
                fd: conn_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: wake_read,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let rc = unsafe {
            libc::poll(
                fds.as_mut_ptr(),
                fds.len() as libc::nfds_t,
                timeout_ms.min(i32::MAX as u32) as i32,
            )
        };
        if rc < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                self.fail(format!("Wayland poll 失败：{error}"));
            }
        } else {
            if fds[1].revents & libc::POLLIN != 0 {
                self.wake.drain();
            }
            if fds[0].revents & (libc::POLLIN | libc::POLLERR | libc::POLLHUP) != 0 {
                match self.conn.recv_events(IoMode::NonBlocking) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                    Err(error) => {
                        self.fail(format!("Wayland 事件读取失败：{error}"));
                    }
                }
            }
        }

        self.conn.dispatch_events(&mut self.state);
        let mut raws = self.process_state();
        let now = Instant::now();
        self.emit_due_repeats(now, &mut raws);
        if raws.is_empty() && self.terminated {
            Some(Vec::new())
        } else {
            Some(raws)
        }
    }

    fn take_forced_close(&mut self) -> bool {
        std::mem::take(&mut self.forced_close)
    }

    fn ime_event_is_current(&self, epoch: u64) -> bool {
        epoch == 0 || (epoch == self.state.ime_epoch && !self.terminated)
    }

    fn after_event(&mut self, tree: &mut UiTree) {
        if self.terminated {
            return;
        }
        observe_ime_focus(&mut self.state, tree);
    }

    fn viewport(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn dpi_scale(&self) -> f32 {
        self.scale
    }

    fn relayout(&mut self, tree: &mut UiTree) {
        if self.terminated {
            return;
        }
        let (width, height) = self.physical_size();
        self.soft.resize(width, height);
        tree.layout(Size::new(width as f32, height as f32), &self.soft);
        tree.invalidate_all();
        self.popup_repaint_hint = true;
    }

    fn render(&mut self, tree: &mut UiTree) -> Result<RenderOutcome, String> {
        if let Some(error) = self.state.fatal_error.clone() {
            return Err(error);
        }
        if self.terminated {
            return Err("Wayland 窗口已终止，无法渲染".to_string());
        }
        if !self.configured {
            return Ok(RenderOutcome::RetryScheduled {
                after: Duration::from_millis(4),
            });
        }
        // 无障碍动作是异步到达的。每次进入既定帧边界都先同步树并回派动作，
        // 若动作修改了 UI（例如点击按钮），随后看到的脏区会在本帧直接绘制。
        #[cfg(feature = "a11y")]
        self.pump_a11y(tree);
        self.apply_popup_dismissals(tree);
        let mut plan = native_popup_plan_for(tree);
        if let Some(epoch) = tree.pointer_capture_loss_epoch() {
            if tree.acknowledge_pointer_capture_lost(epoch) {
                tree.invalidate_all();
                plan = native_popup_plan_for(tree);
            }
        }

        let popup_hint = std::mem::take(&mut self.popup_repaint_hint);
        let need_main = !self.main_mapped || !tree.dirty().is_empty();
        let mut presented = false;
        if need_main {
            if !self.main_mapped {
                tree.invalidate_all();
            }
            match self.render_main_surface(tree)? {
                RenderOutcome::Presented => {
                    self.main_mapped = true;
                    presented = true;
                }
                RenderOutcome::Skipped => {}
                RenderOutcome::RetryScheduled { .. } => {
                    return Ok(RenderOutcome::RetryScheduled {
                        after: Duration::from_millis(4),
                    });
                }
            }
        }

        let force_popup_repaint = presented || popup_hint;
        let popup_sync = match self.sync_native_popups(tree, &plan, force_popup_repaint) {
            Ok(result) => result,
            Err(error) => {
                self.fallback_native_popups(tree, error);
                self.flush()?;
                return Ok(RenderOutcome::RetryScheduled {
                    after: Duration::from_millis(4),
                });
            }
        };
        presented |= popup_sync.presented;
        self.flush()?;
        if popup_sync.retry {
            Ok(RenderOutcome::RetryScheduled {
                after: Duration::from_millis(4),
            })
        } else if presented {
            Ok(RenderOutcome::Presented)
        } else {
            Ok(RenderOutcome::Skipped)
        }
    }

    fn set_fullscreen(&mut self, on: bool) -> Result<(), String> {
        if self.terminated {
            return Err("Wayland 窗口已终止，无法切换全屏".to_string());
        }
        if self.fullscreen == on {
            return Ok(());
        }
        if on {
            self.objects.toplevel.set_fullscreen(&mut self.conn, None);
        } else {
            self.objects.toplevel.unset_fullscreen(&mut self.conn);
        }
        self.fullscreen = on;
        self.objects.surface.commit(&mut self.conn);
        self.flush()
    }

    /// 通过 `xdg_toplevel` 请求切换窗口状态。
    ///
    /// Wayland 的状态转换由 compositor 异步完成：这里只提交最大化/最小化
    /// 请求，不伪造 [`WindowEvent::StateChanged`]；真实状态变化在后续
    /// `xdg_toplevel.configure` 中上报。目标与当前可观测状态一致时不发送
    /// 任何请求。
    fn set_window_state(&mut self, state: WindowState) -> Result<(), String> {
        if self.terminated {
            return Err("Wayland 窗口已终止，无法切换窗口状态".to_string());
        }
        let plan = plan_window_state(state, self.maximized, self.fullscreen);
        if !plan.is_noop() {
            if plan.unset_fullscreen {
                self.objects.toplevel.unset_fullscreen(&mut self.conn);
            }
            if plan.unset_maximized {
                self.objects.toplevel.unset_maximized(&mut self.conn);
            }
            if plan.set_maximized {
                self.objects.toplevel.set_maximized(&mut self.conn);
            }
            if plan.set_minimized {
                self.objects.toplevel.set_minimized(&mut self.conn);
            }
            self.objects.surface.commit(&mut self.conn);
            self.flush()?;
        }
        Ok(())
    }

    fn set_theme(&mut self, theme: Theme) -> Result<(), String> {
        if self.terminated {
            return Err("Wayland 窗口已终止，无法切换主题".to_string());
        }
        self.theme = Some(theme);
        self.soft.set_theme(theme)?;
        for entry in &mut self.popup_entries {
            entry.soft.set_theme(theme)?;
            entry.needs_repaint = true;
        }
        self.popup_repaint_hint = true;
        Ok(())
    }

    fn take_system_theme_update(&mut self) -> Option<Theme> {
        if self.theme_mode != Some(y901_ui::theme::ThemeMode::System) {
            return None;
        }
        // Wayland 没有跨 compositor 的系统主题协议；不伪造更新。
        None
    }

    fn suppress_system_theme_updates(&mut self) {
        self.theme_mode = None;
    }

    fn refresh_a11y(&mut self, tree: &mut UiTree) {
        #[cfg(feature = "a11y")]
        if !self.terminated {
            self.pump_a11y(tree);
        }
        #[cfg(not(feature = "a11y"))]
        let _ = tree;
    }

    fn request_focus(&mut self) -> Result<(), String> {
        Err("request_focus: Wayland 协议不允许客户端主动抢占焦点".to_string())
    }

    fn apply_window_attributes(&mut self, attributes: WindowAttributes) -> Result<(), String> {
        if self.terminated {
            return Err("Wayland 窗口已终止，无法更新属性".to_string());
        }
        attributes.validate()?;
        if attributes.position().is_some() || attributes.clears_position() {
            return Err("Wayland 原生后端不支持客户端指定顶层窗口位置".to_string());
        }
        self.window_attributes = self.window_attributes.merged(attributes);
        apply_size_constraints(
            &mut self.conn,
            self.objects.toplevel,
            self.window_attributes,
            (self.logical_width, self.logical_height),
        );
        self.objects.surface.commit(&mut self.conn);
        self.flush()
    }

    fn after_frame(&mut self, tree: &mut UiTree, host: &mut dyn Host) {
        // 命令/idle/动画可能在不产生新平台事件的情况下切换焦点，帧边界
        // 需要再观察一次，确保随后写回的 IME 上下文属于最新控件。
        observe_ime_focus(&mut self.state, tree);
        if let Some(input) = self.state.text_input {
            let position = host.ime_position(tree);
            let want = self.state.keyboard_focus && position.is_some();
            let content_type = if want {
                wayland_focused_content_type(tree)
            } else {
                WaylandTextInputContentType::NORMAL
            };
            let was_enabled = self.state.text_input_enabled;
            let mut needs_commit = {
                let mut requests = WaylandTextInputContentRequests {
                    input,
                    conn: &mut self.conn,
                };
                sync_text_input_content_type(&mut self.state, &mut requests, want, content_type)
            };
            if !want {
                if needs_commit {
                    input.commit(&mut self.conn);
                }
                if was_enabled {
                    self.state.last_surrounding = None;
                    self.state.pending_delete = None;
                    self.state.ime_commit_since_surrounding = false;
                    cancel_ime_composition(&mut self.state);
                }
            } else {
                if let Some((x, y)) = position {
                    let caret = tree.focused_ime_caret_rect();
                    if let Some(origin) = self.state.ime_surface_origin(self.scale) {
                        if let Some((rect_x, rect_y, width, height)) =
                            wayland_cursor_rectangle_for_origin((x, y), caret, origin)
                        {
                            input.set_cursor_rectangle(
                                &mut self.conn,
                                rect_x,
                                rect_y,
                                width,
                                height,
                            );
                            needs_commit = true;
                        }
                    }
                }
                let snapshot =
                    tree.focused_ime_text_store_snapshot(WAYLAND_TEXT_INPUT_CAPABILITIES);
                match snapshot.as_ref().and_then(wayland_surrounding_payload) {
                    Some(payload) => {
                        let changed = self
                            .state
                            .last_surrounding
                            .as_ref()
                            .map(|cached| &cached.payload)
                            != Some(&payload);
                        if changed {
                            if let Ok(text) = std::ffi::CString::new(payload.text.as_str()) {
                                let had_previous = self.state.last_surrounding.is_some();
                                input.set_surrounding_text(
                                    &mut self.conn,
                                    text,
                                    payload.cursor,
                                    payload.anchor,
                                );
                                if had_previous {
                                    let cause = if self.state.ime_commit_since_surrounding {
                                        zwp_text_input_v3::ChangeCause::InputMethod
                                    } else {
                                        zwp_text_input_v3::ChangeCause::Other
                                    };
                                    input.set_text_change_cause(&mut self.conn, cause);
                                }
                                needs_commit = true;
                                self.state.last_surrounding = Some(CachedWaylandSurrounding {
                                    payload,
                                    snapshot: snapshot.expect("payload implies snapshot"),
                                });
                                self.state.ime_commit_since_surrounding = false;
                            }
                        } else if let Some(cached) = self.state.last_surrounding.as_mut() {
                            cached.snapshot = snapshot.expect("payload implies snapshot");
                        }
                    }
                    None => {
                        // 活动组合态下控件快照为 None 是预期行为，保留组合前上下文；
                        // 非组合态则说明焦点移到不支持 surrounding-text 的控件
                        // （密码/禁用/非文本），清除旧文本避免泄漏或串上下文。
                        if !self.state.ime_composition_active
                            && self.state.last_surrounding.is_some()
                        {
                            self.state.last_surrounding = None;
                            self.state.pending_delete = None;
                            input.set_surrounding_text(
                                &mut self.conn,
                                std::ffi::CString::new("").expect("static empty string"),
                                0,
                                0,
                            );
                            input.set_text_change_cause(
                                &mut self.conn,
                                zwp_text_input_v3::ChangeCause::Other,
                            );
                            needs_commit = true;
                        }
                    }
                }
                if needs_commit {
                    input.commit(&mut self.conn);
                }
            }
        }
        self.apply_cursor(tree);
        let _ = self.flush();
    }
}

fn cancel_ime_composition(state: &mut State) {
    if !state.ime_composition_active {
        return;
    }
    state.ime_composition_active = false;
    state.ime_epoch = state.ime_epoch.wrapping_add(1).max(1);
    let epoch = state.ime_epoch;
    state.push_event(RawEvent::ImePreedit {
        preedit: Composition::empty(),
        epoch,
    });
}

/// 在 `zwp_text_input_v3.done` 时统一应用预编辑/提交的双缓冲状态。
///
/// 按协议顺序应用：移除旧预编辑 → 删除 surrounding-text → 提交文本 →
/// 设置新预编辑。协议允许 `done` 不带新的 `preedit_string`：这表示撤销当前
/// 预编辑，因此客户端仍在组合态时必须主动发一次空预编辑结束组合。
fn apply_text_input_done(state: &mut State) {
    let pending_preedit = state.pending_preedit.take();
    let pending_delete = state.pending_delete.take();
    let pending_commit = state.pending_commit.take();

    let delete_requested = pending_delete
        .as_ref()
        .is_some_and(|pending| pending.before_length != 0 || pending.after_length != 0);
    let commit_requested = pending_commit.as_ref().is_some_and(|text| !text.is_empty());
    if delete_requested || commit_requested || pending_preedit.is_none() {
        cancel_ime_composition(state);
    }

    if let Some(pending) = pending_delete {
        if let Some(request) = pending.surrounding.as_ref().and_then(|cached| {
            TextStoreDeleteRequest::from_wayland(
                &cached.snapshot,
                state.ime_epoch,
                pending.before_length,
                pending.after_length,
            )
        }) {
            state.ime_commit_since_surrounding = true;
            state.push_event(RawEvent::ImeDelete { request });
        }
    }

    if let Some(text) = pending_commit {
        if !text.is_empty() {
            state.ime_composition_active = false;
            state.ime_commit_since_surrounding = true;
            let epoch = state.ime_epoch;
            state.push_event(RawEvent::Ime {
                text,
                composition: false,
                epoch,
            });
        }
    }

    if let Some(pending) = pending_preedit {
        let preedit = preedit_composition(pending.text, pending.cursor_begin, pending.cursor_end);
        state.ime_composition_active = preedit.is_active();
        let epoch = state.ime_epoch;
        state.push_event(RawEvent::ImePreedit { preedit, epoch });
    }
}

/// `zwp_text_input_v3` 在 `done` 前累积的预编辑数据。
#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingPreedit {
    text: String,
    cursor_begin: i32,
    cursor_end: i32,
}

/// 在 `done` 前捕获的删除请求及其 surrounding-text 上下文。
///
/// 回调到达时立即克隆缓存，防止同一 `done` 前帧边界刷新上下文导致删除落到
/// 新正文或新修订号上；同一批内后一次删除按协议覆盖前一次。
#[derive(Clone, Debug)]
struct PendingDeleteSurroundingText {
    before_length: u32,
    after_length: u32,
    surrounding: Option<CachedWaylandSurrounding>,
}

fn capture_pending_delete(state: &mut State, before_length: u32, after_length: u32) {
    state.pending_delete = Some(PendingDeleteSurroundingText {
        before_length,
        after_length,
        surrounding: state.last_surrounding.clone(),
    });
}

/// 把 `preedit_string` 的文本与 cursor 字节范围转换为框架 [`Composition`]。
///
/// 协议定义：`cursor_begin`/`cursor_end` 是 preedit 文本内的字节偏移；
/// 两者均为 `-1` 表示隐藏光标；相等时为折叠光标；不等时表示 preedit 内选区。
/// 任意负值按隐藏处理，越界偏移钳制到文本长度，最终由
/// [`Composition::set_with_metadata`] 吸附到 UTF-8 字素边界。
fn preedit_composition(text: String, cursor_begin: i32, cursor_end: i32) -> Composition {
    let mut composition = Composition::empty();
    if text.is_empty() {
        return composition;
    }
    let (selection, cursor) = if cursor_begin < 0 || cursor_end < 0 {
        (None, None)
    } else {
        let begin = (cursor_begin as usize).min(text.len());
        let end = (cursor_end as usize).min(text.len());
        let selection = (begin != end).then_some((begin, end));
        (selection, Some(end))
    };
    composition.set_with_metadata(text, selection, cursor, [], []);
    composition
}

/// 观察 UI 树当前焦点控件身份；返回是否发生了真实变化。
///
/// 首次观察只建立基线。身份变化时推进 IME 世代、丢弃尚未 `done` 的双缓冲
/// preedit/commit 数据，并取消仍在进行的组合态，避免旧焦点控件的迟到提交
/// 进入新控件。Wayland 后端没有独立原生弹层，控件 id 已足够区分事实源。
fn observe_ime_focus(state: &mut State, tree: &mut UiTree) -> bool {
    let focus = tree.focus().map(str::to_owned);
    observe_ime_focus_id(state, focus)
}

fn observe_ime_focus_id(state: &mut State, focus: Option<String>) -> bool {
    match &state.ime_focus_observed {
        Some(previous) if previous == &focus => false,
        Some(_) => {
            state.ime_focus_observed = Some(focus);
            state.ime_epoch = state.ime_epoch.wrapping_add(1).max(1);
            state.pending_preedit = None;
            state.pending_delete = None;
            state.pending_commit = None;
            cancel_ime_composition(state);
            true
        }
        None => {
            state.ime_focus_observed = Some(focus);
            false
        }
    }
}

fn reset_key_state(state: &mut State) {
    state.pressed_keys.clear();
    state.repeat = None;
    state.compose.reset();
    state.compose_pressed.clear();
}

fn reset_modifiers(state: &mut State) {
    state.keyboard_mods = ModifierState::default();
}

fn clear_selection_offer(conn: &mut Connection<State>, state: &mut State) {
    if let Some(offer) = state.selection_offer.take() {
        state.forget_offer(offer.id());
        offer.destroy(conn);
    }
    state.selection_mimes.clear();
    if let Some(bridge) = &state.clipboard {
        bridge.set_focused(false);
    }
}

impl Drop for WaylandWindow {
    fn drop(&mut self) {
        self.destroy_all_popup_entries();
        self.state.clear_window_session_state();
        if let Some(bridge) = self.state.clipboard.take() {
            bridge.set_focused(false);
        }
        if let Some(offer) = self.state.selection_offer.take() {
            self.state.forget_offer(offer.id());
            offer.destroy(&mut self.conn);
        }
        if let Some(offer) = self.state.dnd_offer.take() {
            self.state.forget_offer(offer.id());
            offer.destroy(&mut self.conn);
        }
        for (_, pending) in self.state.pending_drop_offers.drain() {
            pending.offer.destroy(&mut self.conn);
        }
        self.destroy_clipboard_sources();
        let cursor_shape_device = self.state.cursor_shape_device.take();
        if self.state.pointer_focus && cursor_shape_device.is_none() {
            if let (Some(pointer), Some(serial)) =
                (self.state.pointer, self.state.pointer_enter_serial)
            {
                pointer.set_cursor(&mut self.conn, serial, None, 0, 0);
            }
        }
        self.destroy_cursor_surfaces();
        if let Some(device) = cursor_shape_device {
            device.destroy(&mut self.conn);
        }

        if let Some(viewport) = self.objects.viewport.take() {
            viewport.destroy(&mut self.conn);
        }
        if let Some(fractional) = self.objects.fractional.take() {
            fractional.destroy(&mut self.conn);
        }
        if let Some(presentation) = self.objects.presentation.take() {
            presentation.destroy(&mut self.conn);
        }
        self.objects.toplevel.destroy(&mut self.conn);
        self.objects.xdg_surface.destroy(&mut self.conn);
        self.objects.surface.destroy(&mut self.conn);
        self.destroy_buffers();

        if let Some(pointer) = self.state.pointer.take() {
            if pointer.version() >= 3 {
                pointer.release(&mut self.conn);
            }
        }
        if let Some(keyboard) = self.state.keyboard.take() {
            if keyboard.version() >= 3 {
                keyboard.release(&mut self.conn);
            }
        }
        self.state.touch_tracker.clear();
        if let Some(touch) = self.state.touch.take() {
            if touch.version() >= 3 {
                touch.release(&mut self.conn);
            }
        }
        if let Some(text_input) = self.state.text_input.take() {
            text_input.destroy(&mut self.conn);
        }
        if let Some(device) = self.objects.data_device.take() {
            if device.version() >= 2 {
                device.release(&mut self.conn);
            }
        }
        if let Some(manager) = self.objects.text_input_manager.take() {
            manager.destroy(&mut self.conn);
        }
        if let Some(manager) = self.objects.fractional_manager.take() {
            manager.destroy(&mut self.conn);
        }
        if let Some(manager) = self.objects.viewporter.take() {
            manager.destroy(&mut self.conn);
        }
        if let Some(manager) = self.state.cursor_shape_manager.take() {
            manager.destroy(&mut self.conn);
        }
        if let Some(seat) = self.objects.seat.take() {
            if seat.version() >= 5 {
                seat.release(&mut self.conn);
            }
        }
        for output in self.objects.outputs.drain(..) {
            if output.version() >= 3 {
                output.release(&mut self.conn);
            }
        }
        self.objects.xdg_wm_base.destroy(&mut self.conn);
        let _ = self.conn.flush(IoMode::NonBlocking);
    }
}

fn create_shell_objects<D>(
    conn: &mut Connection<D>,
    compositor: &WlCompositor,
    xdg_wm_base: &XdgWmBase,
) -> (WlSurface, XdgSurface, XdgToplevel) {
    let surface = compositor.create_surface(conn);
    let xdg_surface = xdg_wm_base.get_xdg_surface(conn, surface);
    let toplevel = xdg_surface.get_toplevel(conn);
    (surface, xdg_surface, toplevel)
}

fn surface_callback(ctx: EventCtx<State, WlSurface>) {
    match ctx.event {
        wl_surface::Event::Enter(output) => ctx.state.enter_output(output),
        wl_surface::Event::Leave(output) => ctx.state.leave_output(output),
        _ => {}
    }
}

fn popup_surface_callback(ctx: EventCtx<State, WlSurface>) {
    match ctx.event {
        wl_surface::Event::Enter(output) => ctx.state.enter_popup_output(ctx.proxy.id(), output),
        wl_surface::Event::Leave(output) => ctx.state.leave_popup_output(ctx.proxy.id(), output),
        _ => {}
    }
}

fn fractional_scale_callback(ctx: EventCtx<State, WpFractionalScaleV1>) {
    let wp_fractional_scale_v1::Event::PreferredScale(scale) = ctx.event else {
        return;
    };
    let Some(surface) = ctx.state.fractional_surfaces.get(&ctx.proxy.id()).copied() else {
        return;
    };
    ctx.state.apply_surface_fractional_scale(surface, scale);
}

fn popup_xdg_surface_callback(ctx: EventCtx<State, XdgSurface>) {
    if let xdg_surface::Event::Configure(serial) = ctx.event {
        if let Some(token) = ctx.state.popup_xdg_surfaces.get(&ctx.proxy.id()).copied() {
            ctx.state.popup_configure_serials.insert(token, serial);
            ctx.state.popup_event_seen = true;
        }
    }
}

fn popup_xdg_popup_callback(ctx: EventCtx<State, XdgPopup>) {
    let Some(token) = ctx.state.popup_xdg_popups.get(&ctx.proxy.id()).copied() else {
        return;
    };
    match ctx.event {
        xdg_popup::Event::Configure(args) => {
            ctx.state.popup_configures.insert(
                token,
                PopupConfigure {
                    x: args.x,
                    y: args.y,
                    width: args.width,
                    height: args.height,
                },
            );
            ctx.state.popup_event_seen = true;
        }
        xdg_popup::Event::PopupDone => {
            ctx.state.popup_done.insert(token);
            ctx.state.popup_event_seen = true;
        }
        xdg_popup::Event::Repositioned(_) => {
            ctx.state.popup_event_seen = true;
        }
        _ => {}
    }
}

fn ensure_popup_buffers(
    conn: &mut Connection<State>,
    shm: &WlShm,
    entry: &mut PopupEntry,
) -> Result<(), String> {
    let stale = entry.buffers.iter().any(|slot| match slot {
        Some(buffer) => !buffer.matches(entry.physical_width, entry.physical_height),
        None => false,
    });
    if stale {
        for slot in &mut entry.buffers {
            if let Some(buffer) = slot.take() {
                if buffer.busy {
                    entry.retired_buffers.push(buffer);
                } else {
                    let mut buffer = buffer;
                    buffer.destroy(conn);
                }
            }
        }
    }
    if entry.buffers.iter().all(|slot| slot.is_some()) {
        return Ok(());
    }
    for index in 0..2 {
        if entry.buffers[index].is_none() {
            let buffer = ShmBuffer::new(conn, shm, entry.physical_width, entry.physical_height)?;
            if let Some(wl_buffer) = buffer.wl_buffer() {
                conn.set_callback_for(wl_buffer, |ctx: EventCtx<State, WlBuffer>| {
                    let wl_buffer::Event::Release = ctx.event;
                    ctx.state.released.push(ctx.proxy.id());
                });
            }
            entry.buffers[index] = Some(buffer);
        }
    }
    Ok(())
}

fn take_popup_free_buffer(entry: &mut PopupEntry) -> Option<usize> {
    for offset in 0..2 {
        let index = (entry.next_buffer + offset) % 2;
        if entry.buffers[index]
            .as_ref()
            .is_some_and(|buffer| !buffer.busy)
        {
            entry.next_buffer = (index + 1) % 2;
            return Some(index);
        }
    }
    None
}

fn physical_dimensions(width: u32, height: u32, scale: f32) -> Result<(u32, u32), String> {
    let scale = if scale.is_finite() && scale >= 1.0 {
        scale
    } else {
        1.0
    };
    let physical_width = ((width as f64) * scale as f64).round() as u32;
    let physical_height = ((height as f64) * scale as f64).round() as u32;
    let physical_width = physical_width.max(1);
    let physical_height = physical_height.max(1);
    if physical_width > MAX_SURFACE_DIM || physical_height > MAX_SURFACE_DIM {
        return Err(format!(
            "Wayland 表面尺寸过大：{physical_width}x{physical_height}（上限 {MAX_SURFACE_DIM}）"
        ));
    }
    Ok((physical_width, physical_height))
}

fn apply_size_constraints<D>(
    conn: &mut Connection<D>,
    toplevel: XdgToplevel,
    attributes: WindowAttributes,
    current_logical: (u32, u32),
) {
    let (min_width, min_height, max_width, max_height) = if attributes.resizable() == Some(false) {
        let (w, h) = (
            current_logical.0.min(i32::MAX as u32) as i32,
            current_logical.1.min(i32::MAX as u32) as i32,
        );
        (w, h, w, h)
    } else {
        let min = attributes.min_size();
        let max = attributes.max_size();
        (
            min.map_or(0, |size| size.width().min(i32::MAX as u32) as i32),
            min.map_or(0, |size| size.height().min(i32::MAX as u32) as i32),
            max.map_or(0, |size| size.width().min(i32::MAX as u32) as i32),
            max.map_or(0, |size| size.height().min(i32::MAX as u32) as i32),
        )
    };
    toplevel.set_min_size(conn, min_width, min_height);
    toplevel.set_max_size(conn, max_width, max_height);
}

fn seat_capability_removed(was_present: bool, is_present: bool) -> bool {
    was_present && !is_present
}

fn should_dismiss_native_popups_on_keyboard_leave(
    has_open_popup_surfaces: bool,
    has_grabbing_popup: bool,
) -> bool {
    has_open_popup_surfaces && !has_grabbing_popup
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyboardLeaveDecision {
    IgnoreStaleSurface,
    DismissPopups,
    KeepPopups,
}

fn keyboard_leave_decision(
    active_keyboard_surface: Option<wayrs_client::core::ObjectId>,
    leaving_surface: wayrs_client::core::ObjectId,
    has_open_popup_surfaces: bool,
    has_grabbing_popup: bool,
) -> KeyboardLeaveDecision {
    if active_keyboard_surface.is_some_and(|surface| surface != leaving_surface) {
        return KeyboardLeaveDecision::IgnoreStaleSurface;
    }
    if should_dismiss_native_popups_on_keyboard_leave(has_open_popup_surfaces, has_grabbing_popup) {
        KeyboardLeaveDecision::DismissPopups
    } else {
        KeyboardLeaveDecision::KeepPopups
    }
}

fn seat_callback(ctx: EventCtx<State, WlSeat>) {
    if let wl_seat::Event::Capabilities(capabilities) = ctx.event {
        ctx.state.capabilities.seat = true;
        let pointer = capabilities.contains(wl_seat::Capability::Pointer);
        let keyboard = capabilities.contains(wl_seat::Capability::Keyboard);
        let touch = capabilities.contains(wl_seat::Capability::Touch);
        let pointer_removed = seat_capability_removed(ctx.state.pointer.is_some(), pointer);
        let keyboard_removed = seat_capability_removed(ctx.state.keyboard.is_some(), keyboard);
        let touch_removed = seat_capability_removed(ctx.state.touch.is_some(), touch);
        if pointer_removed || keyboard_removed || touch_removed {
            ctx.state.clear_grab_input_serial();
        }

        if pointer && ctx.state.pointer.is_none() {
            let handle = ctx.proxy.get_pointer(ctx.conn);
            ctx.conn.set_callback_for(handle, pointer_callback);
            ctx.state.pointer = Some(handle);
        } else if !pointer {
            release_pressed_mouse_buttons(ctx.state);
            if let Some(device) = ctx.state.cursor_shape_device.take() {
                device.destroy(ctx.conn);
            }
            if let Some(handle) = ctx.state.pointer.take() {
                if handle.version() >= 3 {
                    handle.release(ctx.conn);
                }
            }
            ctx.state.pointer_focus = false;
            ctx.state.pointer_surface = None;
            ctx.state.pointer_enter_serial = None;
            ctx.state.cursor_applied = None;
            ctx.state.cursor_error_shape = None;
            ctx.state.last_pointer = None;
        }
        if let (Some(manager), Some(pointer)) = (ctx.state.cursor_shape_manager, ctx.state.pointer)
        {
            if ctx.state.cursor_shape_device.is_none() {
                ctx.state.cursor_shape_device = Some(manager.get_pointer(ctx.conn, pointer));
            }
        }

        if keyboard && ctx.state.keyboard.is_none() {
            let handle = ctx.proxy.get_keyboard(ctx.conn);
            ctx.conn.set_callback_for(handle, keyboard_callback);
            ctx.state.keyboard = Some(handle);
        } else if !keyboard {
            if let Some(handle) = ctx.state.keyboard.take() {
                if handle.version() >= 3 {
                    handle.release(ctx.conn);
                }
                ctx.state.keyboard_focus = false;
                ctx.state.keyboard_surface = None;
                ctx.state.text_input_surface = None;
                reset_key_state(ctx.state);
                reset_modifiers(ctx.state);
                ctx.state.keymap = None;
                ctx.state.keymap_bytes = 0;
                ctx.state.ime_epoch = ctx.state.ime_epoch.wrapping_add(1).max(1);
                if let Some(input) = ctx.state.text_input {
                    if ctx.state.text_input_enabled {
                        input.disable(ctx.conn);
                        input.commit(ctx.conn);
                        ctx.state.text_input_enabled = false;
                    }
                }
                ctx.state.last_text_input_content_type = None;
                ctx.state.last_surrounding = None;
                ctx.state.pending_delete = None;
                ctx.state.ime_commit_since_surrounding = false;
                cancel_ime_composition(ctx.state);
                ctx.state.pending_preedit = None;
                ctx.state.pending_commit = None;
                clear_selection_offer(ctx.conn, ctx.state);
                if should_dismiss_native_popups_on_keyboard_leave(
                    !ctx.state.popup_xdg_popups.is_empty(),
                    ctx.state.has_grabbing_popup(),
                ) {
                    ctx.state.dismiss_native_popups = true;
                    ctx.state.popup_event_seen = true;
                }
            }
        }

        if touch && ctx.state.touch.is_none() {
            let handle = ctx.proxy.get_touch(ctx.conn);
            ctx.conn.set_callback_for(handle, touch_callback);
            ctx.state.touch = Some(handle);
        } else if !touch {
            cancel_touch_contacts(ctx.state);
            if let Some(handle) = ctx.state.touch.take() {
                if handle.version() >= 3 {
                    handle.release(ctx.conn);
                }
            }
        }
    }
}

fn handle_touch_down(
    state: &mut State,
    surface_id: wayrs_client::core::ObjectId,
    raw_id: i32,
    x: f32,
    y: f32,
    scale: f32,
    mods: y901_ui::Modifiers,
) -> bool {
    let Some(origin) = state.surface_origin(surface_id, scale) else {
        return false;
    };
    let Some((x, y)) = origin.translate(x, y) else {
        return false;
    };
    let Some(point) = state.touch_tracker.down(raw_id, x, y, 1.0) else {
        return false;
    };
    state.touch_targets.insert(
        raw_id,
        TouchTarget {
            surface: surface_id,
            origin,
        },
    );
    state.push_event(RawEvent::PointerDown {
        pointer: point.pointer,
        kind: PointerKind::Touch,
        x: point.x,
        y: point.y,
        button: MouseButton::Left,
        mods,
    });
    true
}

fn handle_touch_down_with_serial(state: &mut State, input: TouchDownInput) -> bool {
    if !handle_touch_down(
        state,
        input.surface,
        input.raw_id,
        input.x,
        input.y,
        input.scale,
        input.mods,
    ) {
        return false;
    }
    let recorded = state.record_touch_down_serial(input.surface, input.serial, input.scale);
    debug_assert!(
        recorded,
        "validated touch down must belong to a registered window surface"
    );
    true
}

fn handle_touch_motion(state: &mut State, raw_id: i32, x: f32, y: f32, _scale: f32) -> bool {
    let Some(target) = state.touch_targets.get(&raw_id).copied() else {
        return false;
    };
    let Some((x, y)) = target.origin.translate(x, y) else {
        return false;
    };
    let Some(point) = state.touch_tracker.motion(raw_id, x, y, 1.0) else {
        return false;
    };
    state.push_event(RawEvent::PointerMove {
        pointer: point.pointer,
        kind: PointerKind::Touch,
        x: point.x,
        y: point.y,
    });
    true
}

fn handle_touch_up(state: &mut State, raw_id: i32, mods: y901_ui::Modifiers) -> bool {
    let Some(point) = state.touch_tracker.up(raw_id) else {
        state.touch_targets.remove(&raw_id);
        return false;
    };
    state.touch_targets.remove(&raw_id);
    state.push_event(RawEvent::PointerUp {
        pointer: point.pointer,
        kind: PointerKind::Touch,
        x: point.x,
        y: point.y,
        button: MouseButton::Left,
        mods,
    });
    true
}

fn cancel_touch_contacts(state: &mut State) {
    state.touch_targets.clear();
    for point in state.touch_tracker.cancel_all() {
        state.push_event(RawEvent::PointerCancel {
            pointer: point.pointer,
            kind: PointerKind::Touch,
            x: point.x,
            y: point.y,
        });
    }
}

fn cancel_touch_contacts_for_surface(state: &mut State, surface: wayrs_client::core::ObjectId) {
    let mut raw_ids: Vec<i32> = state
        .touch_targets
        .iter()
        .filter(|(_, target)| target.surface == surface)
        .map(|(raw_id, _)| *raw_id)
        .collect();
    raw_ids.sort_unstable();
    for raw_id in raw_ids {
        state.touch_targets.remove(&raw_id);
        if let Some(point) = state.touch_tracker.up(raw_id) {
            state.push_event(RawEvent::PointerCancel {
                pointer: point.pointer,
                kind: PointerKind::Touch,
                x: point.x,
                y: point.y,
            });
        }
    }
}

fn set_mouse_button_pressed(state: &mut State, button: MouseButton, pressed: bool) {
    if pressed {
        if !state.pressed_mouse_buttons.contains(&button) {
            state.pressed_mouse_buttons.push(button);
        }
    } else {
        state.pressed_mouse_buttons.retain(|held| *held != button);
    }
}

/// 指针能力被 compositor 收回时，为仍按下的按钮补发 `MouseUp`。
///
/// 否则上层捕获/拖拽状态会永远等不到释放；补发后清空跟踪表保证幂等。
fn release_pressed_mouse_buttons(state: &mut State) {
    if state.pressed_mouse_buttons.is_empty() {
        return;
    }
    let (x, y) = state.last_pointer.unwrap_or((0.0, 0.0));
    let mods = state.keyboard_mods.framework();
    for button in std::mem::take(&mut state.pressed_mouse_buttons) {
        state.push_event(RawEvent::MouseUp { x, y, button, mods });
    }
}

fn clear_pointer_focus_for_surface(state: &mut State, surface: wayrs_client::core::ObjectId) {
    if state.pointer_surface != Some(surface) {
        return;
    }
    release_pressed_mouse_buttons(state);
    state.pointer_surface = None;
    state.pointer_focus = false;
    state.pointer_enter_serial = None;
    state.cursor_applied = None;
    state.cursor_error_shape = None;
    state.last_pointer = None;
}

fn touch_callback(ctx: EventCtx<State, WlTouch>) {
    let scale = ctx.state.scale;
    match ctx.event {
        wl_touch::Event::Down(wl_touch::DownArgs {
            serial,
            surface,
            id,
            x,
            y,
            ..
        }) => {
            let mods = ctx.state.keyboard_mods.framework();
            if handle_touch_down_with_serial(
                ctx.state,
                TouchDownInput {
                    surface,
                    raw_id: id,
                    x: x.as_f32(),
                    y: y.as_f32(),
                    scale,
                    mods,
                    serial,
                },
            ) {
                if let Some(bridge) = &ctx.state.clipboard {
                    bridge.update_serial(serial);
                }
            }
        }
        wl_touch::Event::Motion(wl_touch::MotionArgs { id, x, y, .. }) => {
            handle_touch_motion(ctx.state, id, x.as_f32(), y.as_f32(), scale);
        }
        wl_touch::Event::Up(wl_touch::UpArgs { serial, id, .. }) => {
            let mods = ctx.state.keyboard_mods.framework();
            if handle_touch_up(ctx.state, id, mods) {
                if let Some(bridge) = &ctx.state.clipboard {
                    bridge.update_serial(serial);
                }
            }
        }
        wl_touch::Event::Cancel => {
            cancel_touch_contacts(ctx.state);
        }
        wl_touch::Event::Frame | wl_touch::Event::Shape(_) | wl_touch::Event::Orientation(_) => {}
        _ => {}
    }
}

fn pointer_callback(ctx: EventCtx<State, WlPointer>) {
    let scale = ctx.state.scale;
    match ctx.event {
        wl_pointer::Event::Enter(wl_pointer::EnterArgs {
            serial,
            surface,
            surface_x,
            surface_y,
            ..
        }) => {
            if let Some(bridge) = &ctx.state.clipboard {
                bridge.update_serial(serial);
            }
            ctx.state.pointer_focus = true;
            ctx.state.pointer_enter_serial = Some(serial);
            ctx.state.pointer_surface = Some(surface);
            ctx.state.cursor_applied = None;
            ctx.state.cursor_error_shape = None;
            if let Some((x, y)) = ctx.state.translate_surface_point(
                surface,
                surface_x.as_f32(),
                surface_y.as_f32(),
                scale,
            ) {
                ctx.state.last_pointer = Some((x, y));
                ctx.state.push_event(RawEvent::MouseMove { x, y });
            } else {
                ctx.state.last_pointer = None;
            }
        }
        wl_pointer::Event::Leave(_) => {
            ctx.state.pointer_focus = false;
            ctx.state.pointer_surface = None;
            ctx.state.pointer_enter_serial = None;
            ctx.state.cursor_applied = None;
            ctx.state.cursor_error_shape = None;
        }
        wl_pointer::Event::Motion(wl_pointer::MotionArgs {
            surface_x,
            surface_y,
            ..
        }) => {
            let Some(surface) = ctx.state.pointer_surface else {
                return;
            };
            let Some((x, y)) = ctx.state.translate_surface_point(
                surface,
                surface_x.as_f32(),
                surface_y.as_f32(),
                scale,
            ) else {
                return;
            };
            ctx.state.last_pointer = Some((x, y));
            ctx.state.push_event(RawEvent::MouseMove { x, y });
        }
        wl_pointer::Event::Button(wl_pointer::ButtonArgs {
            serial,
            button,
            state,
            ..
        }) => {
            if let Some(bridge) = &ctx.state.clipboard {
                bridge.update_serial(serial);
            }
            let Some((x, y)) = ctx.state.last_pointer else {
                return;
            };
            let mouse_button = match button {
                0x110 => MouseButton::Left,
                0x111 => MouseButton::Right,
                0x112 => MouseButton::Middle,
                _ => return,
            };
            let mods = ctx.state.keyboard_mods.framework();
            match state {
                wl_pointer::ButtonState::Pressed => {
                    set_mouse_button_pressed(ctx.state, mouse_button, true);
                    ctx.state.record_pointer_button_serial(serial, true);
                    ctx.state.push_event(RawEvent::MouseDown {
                        x,
                        y,
                        button: mouse_button,
                        mods,
                    });
                }
                wl_pointer::ButtonState::Released => {
                    set_mouse_button_pressed(ctx.state, mouse_button, false);
                    ctx.state.push_event(RawEvent::MouseUp {
                        x,
                        y,
                        button: mouse_button,
                        mods,
                    });
                }
                _ => {}
            }
        }
        wl_pointer::Event::Axis(wl_pointer::AxisArgs { axis, value, .. }) => {
            if axis != wl_pointer::Axis::VerticalScroll {
                return;
            }
            let Some((x, y)) = ctx.state.last_pointer else {
                return;
            };
            let delta = value.as_f32() * 8.0;
            if delta.abs() < f32::EPSILON {
                return;
            }
            ctx.state.push_event(RawEvent::Wheel {
                x,
                y,
                delta,
                mods: ctx.state.keyboard_mods.framework(),
            });
        }
        _ => {}
    }
}

fn handle_key_press(state: &mut State, keycode: u32, now: Instant) {
    let Some(keysym) = keymap::resolve_keysym(state.keymap.as_ref(), keycode, state.keyboard_mods)
    else {
        return;
    };
    if keysym::is_modifier_keysym(keysym) {
        return;
    }
    let repeat = state.pressed_keys.contains_key(&keycode);
    if state.compose.is_composing() || state.compose.starts_with(keysym) {
        state.pressed_keys.insert(keycode, None);
        state.compose_pressed.insert(keycode);
        state.repeat = None;
        if !repeat {
            match state.compose.feed(keysym) {
                ComposeFeed::Consumed | ComposeFeed::Ignored => {}
                ComposeFeed::Commit(text) => {
                    for character in text.chars() {
                        state.push_event(RawEvent::Char { c: character });
                    }
                }
            }
        }
        return;
    }
    let Some(translated) = keymap::translate_keysym(keysym) else {
        return;
    };
    state.pressed_keys.insert(keycode, Some(translated.key));
    let mods = state.keyboard_mods.framework();
    state.push_event(RawEvent::KeyDown {
        key: translated.key,
        mods,
        repeat,
    });
    if !repeat && state.repeat_rate_hz > 0 {
        let delay = state.repeat_delay_ms.max(0) as u64;
        state.repeat = Some(RepeatState {
            keycode,
            next_at: now + Duration::from_millis(delay),
            rate_hz: state.repeat_rate_hz,
        });
    }
}

fn handle_key_release(state: &mut State, keycode: u32) {
    let compose_consumed = state.compose_pressed.remove(&keycode);
    let pressed_key = state.pressed_keys.remove(&keycode).flatten();
    if state.repeat.is_some_and(|repeat| repeat.keycode == keycode) {
        state.repeat = None;
    }
    if compose_consumed {
        return;
    }
    let key = if let Some(key) = pressed_key {
        key
    } else {
        let Some(keysym) =
            keymap::resolve_keysym(state.keymap.as_ref(), keycode, state.keyboard_mods)
        else {
            return;
        };
        if keysym::is_modifier_keysym(keysym) {
            return;
        }
        let Some(translated) = keymap::translate_keysym(keysym) else {
            return;
        };
        translated.key
    };
    state.push_event(RawEvent::KeyUp {
        key,
        mods: state.keyboard_mods.framework(),
    });
}

fn emit_repeat(state: &mut State, now: Instant, out: &mut Vec<RawEvent>) {
    let Some(repeat) = state.repeat else {
        return;
    };
    if repeat.rate_hz <= 0 || now < repeat.next_at {
        return;
    }
    let interval = Duration::from_secs_f64(1.0 / repeat.rate_hz as f64);
    let keycode = repeat.keycode;
    let mods = state.keyboard_mods.framework();
    let Some(keysym) = keymap::resolve_keysym(state.keymap.as_ref(), keycode, state.keyboard_mods)
    else {
        state.repeat = None;
        return;
    };
    if keysym::is_modifier_keysym(keysym) || keysym::is_compose_prefix_keysym(keysym) {
        state.repeat = None;
        return;
    }
    let Some(translated) = keymap::translate_keysym(keysym) else {
        state.repeat = None;
        return;
    };
    out.push(RawEvent::KeyDown {
        key: translated.key,
        mods,
        repeat: true,
    });
    if let Some(stored) = state.pressed_keys.get_mut(&keycode) {
        *stored = Some(translated.key);
    }
    if let Some(current) = state.repeat.as_mut() {
        let mut next = current.next_at + interval;
        if next <= now {
            next = now + interval;
        }
        current.next_at = next;
    }
}

fn keyboard_callback(ctx: EventCtx<State, WlKeyboard>) {
    match ctx.event {
        wl_keyboard::Event::Keymap(wl_keyboard::KeymapArgs { format, fd, size }) => {
            reset_key_state(ctx.state);
            ctx.state.keymap = None;
            ctx.state.keymap_bytes = 0;
            if format != wl_keyboard::KeymapFormat::XkbV1 {
                return;
            }
            match read_keymap(fd, size as usize) {
                Ok(bytes) => match keymap::decode_keymap_bytes(bytes) {
                    Ok(text) => match XkbKeymap::parse(&text) {
                        Ok(parsed) => {
                            ctx.state.keymap = Some(parsed);
                            ctx.state.keymap_bytes = text.len();
                        }
                        Err(error) => {
                            eprintln!(
                                "[y901] Wayland keymap 解析失败，回退内置 US 映射：{error:?}"
                            );
                        }
                    },
                    Err(error) => {
                        eprintln!("[y901] Wayland keymap 编码无效，回退内置 US 映射：{error:?}");
                    }
                },
                Err(error) => {
                    eprintln!("[y901] 读取 Wayland keymap 失败，回退内置 US 映射：{error}");
                }
            }
        }
        wl_keyboard::Event::Enter(wl_keyboard::EnterArgs {
            serial, surface, ..
        }) => {
            ctx.state.dismiss_native_popups = false;
            ctx.state.keyboard_focus = true;
            ctx.state.keyboard_surface = Some(surface);
            if let Some(bridge) = &ctx.state.clipboard {
                bridge.update_serial(serial);
                bridge.set_focused(true);
            }
            reset_key_state(ctx.state);
            reset_modifiers(ctx.state);
            ctx.state.ime_epoch = ctx.state.ime_epoch.wrapping_add(1).max(1);
        }
        wl_keyboard::Event::Leave(wl_keyboard::LeaveArgs { surface, .. }) => {
            match keyboard_leave_decision(
                ctx.state.keyboard_surface,
                surface,
                !ctx.state.popup_xdg_popups.is_empty(),
                ctx.state.has_grabbing_popup(),
            ) {
                KeyboardLeaveDecision::IgnoreStaleSurface => return,
                KeyboardLeaveDecision::DismissPopups => {
                    ctx.state.dismiss_native_popups = true;
                    ctx.state.popup_event_seen = true;
                }
                KeyboardLeaveDecision::KeepPopups => {}
            }
            ctx.state.keyboard_focus = false;
            ctx.state.keyboard_surface = None;
            if ctx.state.text_input_surface == Some(surface) {
                ctx.state.text_input_surface = None;
            }
            clear_selection_offer(ctx.conn, ctx.state);
            reset_key_state(ctx.state);
            reset_modifiers(ctx.state);
            ctx.state.ime_epoch = ctx.state.ime_epoch.wrapping_add(1).max(1);
            if let Some(input) = ctx.state.text_input {
                if ctx.state.text_input_enabled {
                    input.disable(ctx.conn);
                    input.commit(ctx.conn);
                    ctx.state.text_input_enabled = false;
                }
            }
            ctx.state.last_text_input_content_type = None;
            ctx.state.last_surrounding = None;
            ctx.state.pending_delete = None;
            ctx.state.ime_commit_since_surrounding = false;
            cancel_ime_composition(ctx.state);
            ctx.state.pending_preedit = None;
            ctx.state.pending_commit = None;
        }
        wl_keyboard::Event::Key(wl_keyboard::KeyArgs {
            serial, key, state, ..
        }) => {
            if let Some(bridge) = &ctx.state.clipboard {
                bridge.update_serial(serial);
            }
            if matches!(state, wl_keyboard::KeyState::Pressed) {
                ctx.state.record_keyboard_key_serial(serial, true);
                handle_key_press(ctx.state, key, Instant::now());
            } else if matches!(state, wl_keyboard::KeyState::Released) {
                handle_key_release(ctx.state, key);
            }
        }
        wl_keyboard::Event::Modifiers(wl_keyboard::ModifiersArgs {
            serial,
            mods_depressed,
            mods_latched,
            mods_locked,
            group,
            ..
        }) => {
            if let Some(bridge) = &ctx.state.clipboard {
                bridge.update_serial(serial);
            }
            ctx.state.keyboard_mods =
                ModifierState::new(mods_depressed, mods_latched, mods_locked, group);
        }
        wl_keyboard::Event::RepeatInfo(wl_keyboard::RepeatInfoArgs { rate, delay }) => {
            ctx.state.repeat_rate_hz = rate.max(0);
            ctx.state.repeat_delay_ms = delay.max(0);
            if let Some(repeat) = ctx.state.repeat.as_mut() {
                repeat.rate_hz = rate.max(0);
            }
        }
        _ => {}
    }
}

fn data_device_callback(ctx: EventCtx<State, WlDataDevice>) {
    match ctx.event {
        wl_data_device::Event::DataOffer(id) => {
            ctx.conn.set_callback_for(
                id,
                |offer_ctx: EventCtx<State, WlDataOffer>| match offer_ctx.event {
                    wl_data_offer::Event::Offer(mime_type) => offer_ctx
                        .state
                        .offer_mimes
                        .entry(offer_ctx.proxy.id())
                        .or_default()
                        .push(mime_type.to_string_lossy().into_owned()),
                    wl_data_offer::Event::SourceActions(actions) => {
                        offer_ctx
                            .state
                            .offer_source_actions
                            .insert(offer_ctx.proxy.id(), actions);
                    }
                    wl_data_offer::Event::Action(action) => {
                        offer_ctx
                            .state
                            .offer_actions
                            .insert(offer_ctx.proxy.id(), action);
                    }
                    _ => {}
                },
            );
            ctx.state.offers.insert(id.id(), id);
            ctx.state.offer_mimes.insert(id.id(), Vec::new());
        }
        wl_data_device::Event::Selection(id) => {
            if let Some(previous) = ctx.state.selection_offer.take() {
                ctx.state.forget_offer(previous.id());
                previous.destroy(ctx.conn);
            }
            ctx.state.selection_mimes.clear();
            if let Some(id) = id {
                let Some(offer) = ctx.state.offers.get(&id).copied() else {
                    if let Some(bridge) = &ctx.state.clipboard {
                        bridge.on_selection_cleared();
                    }
                    return;
                };
                let mimes = ctx.state.offer_mimes.remove(&id).unwrap_or_default();
                ctx.state.selection_mimes = mimes.clone();
                ctx.state.selection_offer = Some(offer);
                if let Some(bridge) = &ctx.state.clipboard {
                    bridge.on_selection(&mimes);
                }
            } else if let Some(bridge) = &ctx.state.clipboard {
                bridge.on_selection_cleared();
            }
        }
        wl_data_device::Event::Enter(wl_data_device::EnterArgs {
            serial,
            surface,
            x,
            y,
            id,
        }) => {
            if let Some(previous) = ctx.state.dnd_offer.take() {
                ctx.state.forget_offer(previous.id());
                previous.destroy(ctx.conn);
            }
            ctx.state.dnd_surface = Some(surface);
            let position = ctx
                .state
                .translate_dnd_point(surface, x.as_f32(), y.as_f32());
            ctx.state.dnd_position = position;
            ctx.state.dnd_mimes.clear();
            ctx.state.dnd_offer = None;
            if let Some(id) = id {
                if let Some(offer) = ctx.state.offers.get(&id).copied() {
                    let mimes = ctx.state.offer_mimes.remove(&id).unwrap_or_default();
                    let source_actions = ctx.state.offer_source_actions.get(&id).copied();
                    ctx.state.dnd_offer = Some(offer);
                    ctx.state.dnd_mimes = mimes;
                    if dnd_enter_can_accept_copy(offer.version(), source_actions) {
                        if let Some(mime) = preferred_uri_mime(&ctx.state.dnd_mimes) {
                            if offer.version() >= 3 {
                                offer.set_actions(
                                    ctx.conn,
                                    DND_RECEIVER_ACTIONS,
                                    DND_RECEIVER_ACTIONS,
                                );
                            }
                            offer.accept(ctx.conn, serial, Some(mime));
                        }
                    }
                }
            }
        }
        wl_data_device::Event::Motion(wl_data_device::MotionArgs { x, y, .. }) => {
            if let Some(surface) = ctx.state.dnd_surface {
                let position = ctx
                    .state
                    .translate_dnd_point(surface, x.as_f32(), y.as_f32());
                ctx.state.dnd_position = position;
            }
        }
        wl_data_device::Event::Leave => {
            if let Some(offer) = ctx.state.dnd_offer.take() {
                ctx.state.forget_offer(offer.id());
                offer.destroy(ctx.conn);
            }
            ctx.state.dnd_surface = None;
            ctx.state.dnd_mimes.clear();
        }
        wl_data_device::Event::Drop => {
            let offer = ctx.state.dnd_offer.take();
            let mimes = std::mem::take(&mut ctx.state.dnd_mimes);
            ctx.state.dnd_surface = None;
            let (x, y) = ctx.state.dnd_position;
            ctx.state.dnd_position = (0.0, 0.0);
            let Some(offer) = offer else {
                return;
            };
            let offer_id = offer.id();
            let offer_version = offer.version();
            let selected_action = ctx.state.offer_actions.get(&offer_id).copied();
            ctx.state.forget_offer(offer_id);
            let mime = preferred_uri_mime(&mimes);
            if !dnd_drop_can_receive_copy(offer_version, selected_action, mime.is_some()) {
                offer.destroy(ctx.conn);
                return;
            }
            let mime = mime.expect("preferred MIME checked above");
            match create_pipe() {
                Ok((read_fd, write_fd)) => {
                    offer.receive(ctx.conn, mime, write_fd);
                    let token = ctx.state.next_drop_token;
                    ctx.state.next_drop_token = ctx.state.next_drop_token.wrapping_add(1).max(1);
                    ctx.state.pending_drop_offers.insert(
                        token,
                        PendingDropOffer {
                            offer,
                            finish_on_success: dnd_drop_must_finish(offer_version, selected_action),
                        },
                    );
                    let tx = ctx.state.drop_tx.clone();
                    let wake = ctx.state.drop_wake.clone();
                    let spawned = std::thread::Builder::new()
                        .name("y901-wayland-drop".to_string())
                        .spawn(move || {
                            let message = drop_message_from_read(
                                token,
                                x,
                                y,
                                read_all_fd(read_fd, DND_MAX_BYTES, DND_READ_TIMEOUT),
                            );
                            let _ = tx.send(message);
                            if let Some(wake) = wake {
                                wake.wake();
                            }
                        });
                    if spawned.is_err() {
                        eprintln!("[y901] Wayland 拖放读取线程创建失败");
                        if let Some(pending) = ctx.state.pending_drop_offers.remove(&token) {
                            pending.offer.destroy(ctx.conn);
                        }
                    }
                }
                Err(error) => {
                    eprintln!("[y901] Wayland 拖放 pipe 失败：{error}");
                    offer.destroy(ctx.conn);
                }
            }
        }
        _ => {}
    }
}

fn data_source_callback(ctx: EventCtx<State, WlDataSource>) {
    match ctx.event {
        wl_data_source::Event::Send(args) => {
            let Some(entry) = ctx.state.clipboard_sources.get(&ctx.proxy.id()) else {
                drop(args.fd);
                return;
            };
            crate::clipboard::write_pipe_async(args.fd, Arc::clone(&entry.text));
        }
        wl_data_source::Event::Cancelled => {
            if let Some(entry) = ctx.state.clipboard_sources.remove(&ctx.proxy.id()) {
                ctx.proxy.destroy(ctx.conn);
                if let Some(bridge) = &ctx.state.clipboard {
                    bridge.on_owned_cancelled(entry.generation);
                }
            }
        }
        _ => {}
    }
}

fn text_input_callback(ctx: EventCtx<State, ZwpTextInputV3>) {
    match ctx.event {
        zwp_text_input_v3::Event::Enter(surface) => {
            ctx.state.text_input_surface = Some(surface);
            ctx.state.pending_preedit = None;
            ctx.state.pending_delete = None;
            ctx.state.pending_commit = None;
            ctx.state.last_text_input_content_type = None;
            ctx.state.last_surrounding = None;
        }
        zwp_text_input_v3::Event::Leave(surface) => {
            if ctx
                .state
                .text_input_surface
                .is_some_and(|current| current != surface)
            {
                return;
            }
            ctx.state.text_input_surface = None;
            ctx.state.pending_preedit = None;
            ctx.state.pending_delete = None;
            ctx.state.pending_commit = None;
            ctx.state.last_text_input_content_type = None;
            ctx.state.last_surrounding = None;
            ctx.state.ime_commit_since_surrounding = false;
            cancel_ime_composition(ctx.state);
        }
        zwp_text_input_v3::Event::PreeditString(zwp_text_input_v3::PreeditStringArgs {
            text,
            cursor_begin,
            cursor_end,
        }) => {
            ctx.state.pending_preedit = Some(PendingPreedit {
                text: text
                    .map(|text| text.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                cursor_begin,
                cursor_end,
            });
        }
        zwp_text_input_v3::Event::CommitString(text) => {
            ctx.state.pending_commit = Some(
                text.map(|text| text.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            );
        }
        zwp_text_input_v3::Event::DeleteSurroundingText(
            zwp_text_input_v3::DeleteSurroundingTextArgs {
                before_length,
                after_length,
            },
        ) => {
            capture_pending_delete(ctx.state, before_length, after_length);
        }
        zwp_text_input_v3::Event::Done(_) => {
            apply_text_input_done(ctx.state);
        }
        _ => {}
    }
}

fn presentation_feedback_callback(ctx: EventCtx<State, WpPresentationFeedback>) {
    match ctx.event {
        wp_presentation_feedback::Event::SyncOutput(_) => {}
        wp_presentation_feedback::Event::Presented(args) => {
            record_presentation_presented(ctx.state, ctx.proxy.id(), args);
        }
        wp_presentation_feedback::Event::Discarded => {
            record_presentation_discarded(ctx.state, ctx.proxy.id());
        }
        _ => {}
    }
}

fn record_presentation_presented(
    state: &mut State,
    feedback_id: wayrs_client::core::ObjectId,
    args: wp_presentation_feedback::PresentedArgs,
) {
    let submitted = state.presentation_pending.remove(&feedback_id).flatten();
    state.presentation_presented = state.presentation_presented.saturating_add(1);
    state.presentation_last_sequence = ((args.seq_hi as u64) << 32) | args.seq_lo as u64;
    state.presentation_last_flags = u32::from(args.flags);
    state.presentation_last_refresh_ns = Some(args.refresh);
    state.presentation_last_latency_ns = match (
        submitted,
        presentation_timestamp_ns(args.tv_sec_hi, args.tv_sec_lo, args.tv_nsec),
    ) {
        (Some(submitted), Some(presented)) if presented >= submitted => Some(presented - submitted),
        (Some(_), Some(_)) => {
            eprintln!(
                "[y901] Wayland presentation clock 异常：presented 早于提交时间，忽略本次延迟"
            );
            None
        }
        _ => None,
    };
}

fn record_presentation_discarded(state: &mut State, feedback_id: wayrs_client::core::ObjectId) {
    state.presentation_pending.remove(&feedback_id);
    state.presentation_discarded = state.presentation_discarded.saturating_add(1);
}

fn presentation_timestamp_ns(tv_sec_hi: u32, tv_sec_lo: u32, tv_nsec: u32) -> Option<u64> {
    if tv_nsec >= 1_000_000_000 {
        return None;
    }
    let seconds = ((tv_sec_hi as u64) << 32) | tv_sec_lo as u64;
    seconds
        .checked_mul(1_000_000_000)
        .and_then(|ns| ns.checked_add(tv_nsec as u64))
}

fn presentation_clock_now_ns(clock_id: u32) -> Option<u64> {
    if clock_id > i32::MAX as u32 {
        return None;
    }
    let mut timestamp = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    let rc = unsafe { libc::clock_gettime(clock_id as libc::clockid_t, &mut timestamp) };
    if rc != 0
        || timestamp.tv_sec < 0
        || timestamp.tv_nsec < 0
        || timestamp.tv_nsec >= 1_000_000_000
    {
        return None;
    }
    (timestamp.tv_sec as u64)
        .checked_mul(1_000_000_000)?
        .checked_add(timestamp.tv_nsec as u64)
}

fn preferred_uri_mime(mimes: &[String]) -> Option<std::ffi::CString> {
    let mime = mimes
        .iter()
        .find(|mime| mime.split(';').next() == Some("text/uri-list"))
        .cloned()?;
    std::ffi::CString::new(mime).ok()
}

/// 解析 `xdg_toplevel.configure` 的 `states` 数组。
///
/// Wayland 数组是本机字节序的 u32 列表。这里只提取项目使用的状态位：
/// `maximized`(1)、`fullscreen`(2)、`activated`(4) 与 `suspended`(9，v6)。
/// 尾部不足 4 字节的畸形输入会被忽略。
fn decode_toplevel_states(states: &[u8]) -> ToplevelStates {
    let mut decoded = ToplevelStates::default();
    for chunk in states.chunks_exact(4) {
        match u32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) {
            1 => decoded.maximized = true,
            2 => decoded.fullscreen = true,
            4 => decoded.activated = true,
            9 => decoded.suspended = true,
            _ => {}
        }
    }
    decoded
}

/// 从 `xdg_toplevel.configure` 状态位推导需要上报的 [`WindowState`]。
///
/// `WindowState` 没有全屏枚举值；全屏由后端内部状态和 `set_fullscreen` 单独
/// 跟踪，这里只把 compositor 报告的 maximized 位映射为 `Maximized`。
fn toplevel_window_state(maximized: bool) -> WindowState {
    if maximized {
        WindowState::Maximized
    } else {
        WindowState::Normal
    }
}

/// 一次 `set_window_state` 需要发送的 `xdg_toplevel` 请求集合（纯函数结果）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WindowStatePlan {
    unset_fullscreen: bool,
    unset_maximized: bool,
    set_maximized: bool,
    set_minimized: bool,
}

impl WindowStatePlan {
    fn is_noop(self) -> bool {
        !self.unset_fullscreen
            && !self.unset_maximized
            && !self.set_maximized
            && !self.set_minimized
    }
}

/// 目标窗口状态 → `xdg_toplevel` 协议请求计划。
///
/// `Normal` 必须离开全屏与最大化；`Maximized` 在需要时先退出全屏再请求
/// 最大化；`Minimized` 只发送最小化请求，恢复时由 compositor 决定回到哪个
/// 稳定状态。目标与当前可观测状态一致时返回全空计划。
fn plan_window_state(state: WindowState, maximized: bool, fullscreen: bool) -> WindowStatePlan {
    match state {
        WindowState::Normal => WindowStatePlan {
            unset_fullscreen: fullscreen,
            unset_maximized: maximized,
            set_maximized: false,
            set_minimized: false,
        },
        WindowState::Minimized => WindowStatePlan {
            unset_fullscreen: false,
            unset_maximized: false,
            set_maximized: false,
            set_minimized: true,
        },
        WindowState::Maximized => WindowStatePlan {
            unset_fullscreen: fullscreen,
            unset_maximized: false,
            set_maximized: !maximized,
            set_minimized: false,
        },
    }
}

fn create_pipe() -> Result<(OwnedFd, OwnedFd), String> {
    let mut fds = [0i32; 2];
    let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
    if rc != 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

fn read_all_fd(fd: OwnedFd, limit: usize, timeout: Duration) -> Result<Vec<u8>, FdReadError> {
    use std::io::Read;
    let raw = fd.as_raw_fd();
    let mut file = std::fs::File::from(fd);
    let deadline = Instant::now() + timeout;
    let mut bytes = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(FdReadError::Timeout);
        }
        let mut poll_fd = libc::pollfd {
            fd: raw,
            events: libc::POLLIN,
            revents: 0,
        };
        let timeout_ms = remaining.as_millis().clamp(1, i32::MAX as u128) as i32;
        let ready = unsafe { libc::poll(&mut poll_fd, 1, timeout_ms) };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(FdReadError::Io(error.to_string()));
        }
        if ready == 0 {
            return Err(FdReadError::Timeout);
        }
        match file.read(&mut buf) {
            Ok(0) => return Ok(bytes),
            Ok(n) => {
                if bytes.len().saturating_add(n) > limit {
                    return Err(FdReadError::TooLarge { limit });
                }
                bytes.extend_from_slice(&buf[..n]);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(FdReadError::Io(error.to_string())),
        }
    }
}

fn drop_message_from_read(
    token: u64,
    x: f32,
    y: f32,
    result: Result<Vec<u8>, FdReadError>,
) -> DropWorkerMessage {
    let bytes = match result {
        Ok(bytes) => bytes,
        Err(error) => {
            return DropWorkerMessage::Failed {
                token,
                reason: error.to_string(),
            };
        }
    };
    let paths = crate::clipboard::uri_list_to_paths(&bytes);
    if paths.is_empty() {
        DropWorkerMessage::Failed {
            token,
            reason: "URI list 为空或没有合法路径".to_string(),
        }
    } else {
        DropWorkerMessage::Ready { token, paths, x, y }
    }
}

fn read_keymap(fd: OwnedFd, size: usize) -> Result<Vec<u8>, String> {
    if size == 0 {
        return Err("keymap 大小为 0".to_string());
    }
    if size > keymap::MAX_KEYMAP_BYTES {
        return Err(format!(
            "keymap 大小 {size} 超过上限 {}",
            keymap::MAX_KEYMAP_BYTES
        ));
    }
    let file = std::fs::File::from(fd);
    let mut bytes = vec![0u8; size];
    let mut read = 0usize;
    while read < size {
        match file.read_at(&mut bytes[read..], read as u64) {
            Ok(0) => break,
            Ok(n) => read += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(format!("读取 keymap 失败：{error}")),
        }
    }
    if read != size {
        return Err(format!("keymap 截断：期望 {size} 字节，实际 {read} 字节"));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek, SeekFrom, Write};
    use std::path::PathBuf;
    use std::process::Command as ProcessCommand;

    use y901_ui::layout::LayoutCache;
    use y901_ui::{
        Command, Constraints, DocumentSelection, Flex, Key, Modifiers, PopupPointerOwner, Rect,
        RenderCtx, TextMetrics, TextStoreCapabilities, TextStoreRevision, TextStoreSnapshot,
        Widget,
    };

    #[test]
    fn surrounding_text_payload_uses_utf8_byte_offsets_relative_to_window() {
        let document = "ab\u{4E2D}c";
        // "a" 0..1, "b" 1..2, "中" 2..5, "c" 5..6
        let selection = DocumentSelection::new(5, 2);
        let snapshot = TextStoreSnapshot::capture(
            TextStoreRevision::new(1),
            document,
            1..6,
            selection,
            true,
            false,
            TextStoreCapabilities::READ_ONLY_SURROUNDING,
        )
        .expect("合法窗口");
        let payload = wayland_surrounding_payload(&snapshot).expect("有效载荷");
        assert_eq!(payload.text, "b\u{4E2D}c");
        assert_eq!(payload.cursor, 1, "cursor 是相对窗口起点的 UTF-8 字节偏移");
        assert_eq!(payload.anchor, 4, "anchor 是相对窗口起点的 UTF-8 字节偏移");
        assert!(payload.cursor < payload.anchor, "方向必须保留");
    }

    #[test]
    fn surrounding_text_payload_fails_closed_on_invalid_or_oversized_snapshots() {
        let capabilities = TextStoreCapabilities::READ_ONLY_SURROUNDING;
        let selection = DocumentSelection::new(0, 3);

        let readonly = TextStoreSnapshot::capture(
            TextStoreRevision::new(1),
            "abc",
            0..3,
            selection,
            false,
            false,
            capabilities,
        )
        .expect("结构快照");
        assert!(wayland_surrounding_payload(&readonly).is_none());

        let no_capability = TextStoreSnapshot::capture(
            TextStoreRevision::new(2),
            "abc",
            0..3,
            selection,
            true,
            false,
            capabilities.with_surrounding_text(false),
        )
        .expect("结构快照");
        assert!(wayland_surrounding_payload(&no_capability).is_none());

        let oversized = "a".repeat(WAYLAND_SURROUNDING_MAX_BYTES + 1);
        let snapshot = TextStoreSnapshot::capture(
            TextStoreRevision::new(3),
            &oversized,
            0..oversized.len(),
            DocumentSelection::new(0, 0),
            true,
            false,
            capabilities,
        )
        .expect("结构快照");
        assert!(
            wayland_surrounding_payload(&snapshot).is_none(),
            "超过协议 4000 字节上限必须 fail closed"
        );

        let with_nul = TextStoreSnapshot::capture(
            TextStoreRevision::new(4),
            "a\0b",
            0..3,
            DocumentSelection::new(0, 3),
            true,
            false,
            capabilities,
        )
        .expect("结构快照");
        assert!(
            wayland_surrounding_payload(&with_nul).is_none(),
            "含 NUL 的文本无法编码为 Wayland string"
        );
    }

    #[test]
    fn cursor_rectangle_projects_matching_caret_in_surface_logical_coordinates() {
        let caret = Rect::new(48.0, 8.0, 4.0, 32.0);
        assert_eq!(
            wayland_cursor_rectangle((48.0, 40.0), Some(caret), 2.0),
            (24, 4, 2, 16),
            "匹配锚点的完整 caret 矩形按 scale 换算为逻辑坐标"
        );
        assert_eq!(
            wayland_cursor_rectangle((48.0, 40.0), Some(caret), 1.0),
            (48, 8, 4, 32)
        );
        assert_eq!(
            wayland_cursor_rectangle((48.0, 40.0), None, 2.0),
            (24, 20, 1, 1),
            "缺少 caret 矩形时保持 1×1 逻辑锚点"
        );
        assert_eq!(
            wayland_cursor_rectangle((48.0, 40.0), Some(Rect::new(60.0, 8.0, 4.0, 32.0)), 2.0),
            (24, 20, 1, 1),
            "宿主改写的锚点与 caret x 不一致时退回 1×1"
        );
        assert_eq!(
            wayland_cursor_rectangle((48.0, 40.0), Some(Rect::new(48.0, 8.0, 4.0, 16.0)), 2.0),
            (24, 20, 1, 1),
            "锚点不在 caret 底边时退回 1×1"
        );
    }

    #[test]
    fn cursor_rectangle_fails_closed_on_invalid_geometry_and_scale() {
        for caret in [
            Rect::new(f32::NAN, 8.0, 4.0, 32.0),
            Rect::new(48.0, f32::INFINITY, 4.0, 32.0),
            Rect::new(48.0, 8.0, 0.0, 32.0),
            Rect::new(48.0, 8.0, 4.0, -1.0),
        ] {
            assert_eq!(
                wayland_cursor_rectangle((48.0, 40.0), Some(caret), 2.0),
                (24, 20, 1, 1),
                "非法 caret 几何必须退回 1×1：{caret:?}"
            );
        }
        assert_eq!(
            wayland_cursor_rectangle(
                (48.0, 40.0),
                Some(Rect::new(48.0, 8.0, 4.0, 32.0)),
                f32::NAN
            ),
            (48, 8, 4, 32),
            "非法 scale 退回 1:1 而不是产生 NaN 坐标"
        );
        let tiny = wayland_cursor_rectangle((48.0, 8.5), Some(Rect::new(48.0, 8.0, 0.5, 0.5)), 4.0);
        assert!(tiny == (12, 2, 1, 1), "协议要求逻辑宽高至少为 1：{tiny:?}");
    }

    #[test]
    fn cursor_rectangle_rebases_popup_ime_geometry_into_surface_local_coordinates() {
        let main_origin = PopupOrigin::main(2.0).expect("合法主表面 origin");
        let caret = Rect::new(48.0, 8.0, 4.0, 32.0);
        assert_eq!(
            wayland_cursor_rectangle_for_origin((48.0, 40.0), Some(caret), main_origin),
            Some(wayland_cursor_rectangle((48.0, 40.0), Some(caret), 2.0)),
            "主表面换算必须与既有窗口坐标行为完全一致"
        );

        let popup_origin = PopupOrigin {
            x: 150.0,
            y: 75.0,
            scale: 1.5,
        };
        assert_eq!(
            wayland_cursor_rectangle_for_origin(
                (240.0, 105.0),
                Some(Rect::new(240.0, 75.0, 6.0, 30.0)),
                popup_origin
            ),
            Some((60, 0, 4, 20)),
            "弹层物理坐标必须先减去树内原点，再按表面缩放换算"
        );
        assert_eq!(
            wayland_cursor_rectangle_for_origin((150.0, 75.0), None, popup_origin),
            Some((0, 0, 1, 1))
        );
        assert_eq!(
            wayland_cursor_rectangle_for_origin((f32::NAN, 75.0), None, popup_origin),
            None
        );
        assert_eq!(
            wayland_cursor_rectangle_for_origin(
                (10.0, 10.0),
                None,
                PopupOrigin {
                    x: 0.0,
                    y: 0.0,
                    scale: 0.5,
                }
            ),
            None,
            "非法 origin 必须 fail closed，不能发送错误 surface-local 坐标"
        );
    }

    #[test]
    fn ime_surface_origin_prefers_text_input_then_keyboard_and_fails_closed_on_unknown() {
        let main = test_object_id(1);
        let popup = test_object_id(2);
        let unknown = test_object_id(3);
        let mut state = test_state(None);
        state.surface_id = Some(main);
        state.scale = 2.0;
        let popup_origin = PopupOrigin {
            x: 200.0,
            y: 100.0,
            scale: 2.0,
        };
        state.popup_surface_origins.insert(popup, popup_origin);

        assert_eq!(state.ime_surface_origin(2.0), PopupOrigin::main(2.0));
        state.keyboard_surface = Some(popup);
        assert_eq!(state.ime_surface_origin(2.0), Some(popup_origin));
        state.text_input_surface = Some(main);
        assert_eq!(state.ime_surface_origin(2.0), PopupOrigin::main(2.0));
        state.text_input_surface = Some(popup);
        assert_eq!(state.ime_surface_origin(2.0), Some(popup_origin));
        state.text_input_surface = Some(unknown);
        assert_eq!(
            state.ime_surface_origin(2.0),
            None,
            "未知 text-input 表面必须跳过 cursor rectangle"
        );
        state.text_input_surface = None;
        state.keyboard_surface = None;
        assert_eq!(state.ime_surface_origin(0.5), None);
    }

    #[test]
    fn grab_input_serial_tracks_only_valid_pressed_inputs_and_is_one_shot() {
        let main = test_object_id(1);
        let popup = test_object_id(2);
        let mut state = test_state(None);
        state.surface_id = Some(main);
        state.scale = 2.0;
        state.popup_surface_origins.insert(
            popup,
            PopupOrigin {
                x: 200.0,
                y: 100.0,
                scale: 2.0,
            },
        );

        state.pointer_focus = true;
        state.pointer_surface = Some(main);
        state.pointer_enter_serial = Some(777);
        state.last_pointer = Some((20.0, 30.0));
        assert!(!state.record_pointer_button_serial(10, false));
        assert_eq!(
            state.grab_input_serial, None,
            "pointer release 不得更新 serial"
        );
        assert!(state.record_pointer_button_serial(10, true));
        assert_eq!(state.grab_input_serial, Some(10));
        assert_eq!(
            state.pointer_enter_serial,
            Some(777),
            "grab serial 必须与 pointer_enter_serial 隔离"
        );
        assert_eq!(state.grab_input_serial.take(), Some(10));
        assert_eq!(
            state.grab_input_serial.take(),
            None,
            "消费后的 serial 不可复用"
        );

        state.pointer_surface = Some(popup);
        assert!(state.record_pointer_button_serial(11, true));
        assert_eq!(state.grab_input_serial.take(), Some(11));
        state.last_pointer = None;
        assert!(!state.record_pointer_button_serial(12, true));
        state.last_pointer = Some((20.0, 30.0));
        state.pointer_surface = Some(test_object_id(99));
        assert!(!state.record_pointer_button_serial(13, true));
        state.pointer_focus = false;
        state.pointer_surface = Some(main);
        assert!(!state.record_pointer_button_serial(14, true));
        assert_eq!(state.grab_input_serial, None);

        state.keyboard_focus = true;
        state.keyboard_surface = Some(main);
        assert!(!state.record_keyboard_key_serial(20, false));
        assert!(state.record_keyboard_key_serial(20, true));
        assert_eq!(state.grab_input_serial, Some(20));
        assert_eq!(state.pointer_enter_serial, Some(777));
        assert_eq!(state.grab_input_serial.take(), Some(20));
        state.keyboard_surface = Some(popup);
        assert!(state.record_keyboard_key_serial(21, true));
        assert_eq!(state.grab_input_serial.take(), Some(21));
        state.keyboard_surface = Some(test_object_id(98));
        assert!(!state.record_keyboard_key_serial(22, true));
        state.keyboard_surface = Some(main);
        state.keyboard_focus = false;
        assert!(!state.record_keyboard_key_serial(23, true));
        assert_eq!(state.grab_input_serial, None);

        let mods = Modifiers::default();
        assert!(handle_touch_down_with_serial(
            &mut state,
            TouchDownInput {
                surface: popup,
                raw_id: 0,
                x: 10.0,
                y: 20.0,
                scale: 2.0,
                mods,
                serial: 30,
            }
        ));
        assert_eq!(state.grab_input_serial, Some(30));
        assert!(
            !handle_touch_down_with_serial(
                &mut state,
                TouchDownInput {
                    surface: popup,
                    raw_id: 0,
                    x: 10.0,
                    y: 20.0,
                    scale: 2.0,
                    mods,
                    serial: 31,
                }
            ),
            "重复 touch down 必须被跟踪器拒绝且不得覆盖 serial"
        );
        assert_eq!(state.grab_input_serial, Some(30));
        assert_eq!(state.grab_input_serial.take(), Some(30));
        assert!(handle_touch_down_with_serial(
            &mut state,
            TouchDownInput {
                surface: popup,
                raw_id: 1,
                x: 5.0,
                y: 5.0,
                scale: 2.0,
                mods,
                serial: 32,
            }
        ));
        assert!(handle_touch_motion(&mut state, 1, 6.0, 6.0, 2.0));
        assert_eq!(
            state.grab_input_serial,
            Some(32),
            "touch motion 不得更新 grab serial"
        );
        assert!(handle_touch_up(&mut state, 1, mods));
        assert_eq!(
            state.grab_input_serial,
            Some(32),
            "touch up 不得更新 grab serial"
        );
        assert!(!handle_touch_down_with_serial(
            &mut state,
            TouchDownInput {
                surface: test_object_id(97),
                raw_id: 2,
                x: 1.0,
                y: 1.0,
                scale: 2.0,
                mods,
                serial: 33,
            }
        ));
        assert_eq!(state.grab_input_serial, Some(32));

        assert!(seat_capability_removed(true, false));
        assert!(!seat_capability_removed(false, false));
        assert!(!seat_capability_removed(false, true));
        state.clear_grab_input_serial();
        assert_eq!(state.grab_input_serial, None);

        state.grab_input_serial = Some(40);
        state.keyboard_surface = Some(popup);
        state.text_input_surface = Some(popup);
        state.popup_tokens.insert(
            1,
            PopupTokenRecord {
                generation: 1,
                surface: popup,
                grab_serial: Some(40),
            },
        );
        state.clear_window_session_state();
        assert_eq!(state.grab_input_serial, None);
        assert_eq!(state.keyboard_surface, None);
        assert_eq!(state.text_input_surface, None);
        assert!(state.popup_tokens.is_empty());
    }

    #[test]
    fn grab_input_serial_is_independent_from_clipboard_and_pointer_enter_serials() {
        struct NoopWaker;
        impl Waker for NoopWaker {
            fn wake(&self) {}
        }

        let hub = crate::clipboard::ClipboardHub::new();
        let bridge = hub.register(Arc::new(NoopWaker));
        bridge.set_focused(true);
        bridge.update_serial(77);

        let main = test_object_id(1);
        let mut state = test_state(None);
        state.surface_id = Some(main);
        state.clipboard = Some(Arc::clone(&bridge));
        state.pointer_focus = true;
        state.pointer_surface = Some(main);
        state.pointer_enter_serial = Some(66);
        state.last_pointer = Some((1.0, 2.0));

        assert!(state.record_pointer_button_serial(88, true));
        assert_eq!(state.pointer_enter_serial, Some(66));
        assert_eq!(hub.set_text("independent"), Ok(()));
        let pending = bridge
            .take_pending_set()
            .expect("clipboard 写入必须携带自己的最近输入 serial");
        assert_eq!(
            pending.serial, 77,
            "grab serial 更新不得覆盖 clipboard serial"
        );
        assert_eq!(state.grab_input_serial, Some(88));
    }

    #[test]
    fn touch_maps_down_motion_up_with_scaled_physical_coordinates() {
        let surface = test_object_id(9);
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        state.surface_id = Some(surface);
        let mods = Modifiers {
            shift: true,
            ..Modifiers::default()
        };

        assert!(handle_touch_down(
            &mut state, surface, 0, 10.0, 20.5, 2.0, mods
        ));
        assert!(handle_touch_motion(&mut state, 0, 12.0, 22.0, 2.0));
        assert!(handle_touch_up(&mut state, 0, mods));

        assert_eq!(
            state.events,
            vec![
                RawEvent::PointerDown {
                    pointer: PointerId::new(1),
                    kind: PointerKind::Touch,
                    x: 20.0,
                    y: 41.0,
                    button: MouseButton::Left,
                    mods,
                },
                RawEvent::PointerMove {
                    pointer: PointerId::new(1),
                    kind: PointerKind::Touch,
                    x: 24.0,
                    y: 44.0,
                },
                RawEvent::PointerUp {
                    pointer: PointerId::new(1),
                    kind: PointerKind::Touch,
                    x: 24.0,
                    y: 44.0,
                    button: MouseButton::Left,
                    mods,
                },
            ],
            "触摸 id 0 必须映射为非零指针身份，坐标按物理 scale 换算，up 使用最后位置"
        );

        state.events.clear();
        assert!(handle_touch_down(
            &mut state,
            surface,
            0,
            1.0,
            2.0,
            1.0,
            Modifiers::default()
        ));
        assert_eq!(
            state.events,
            vec![RawEvent::PointerDown {
                pointer: PointerId::new(1),
                kind: PointerKind::Touch,
                x: 1.0,
                y: 2.0,
                button: MouseButton::Left,
                mods: Modifiers::default(),
            }],
            "up 释放后的触摸 ID 可以复用并保持稳定身份"
        );
    }

    #[test]
    fn touch_ignores_duplicate_unpaired_wrong_surface_and_invalid_contacts() {
        let surface = test_object_id(9);
        let other_surface = test_object_id(10);
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        state.surface_id = Some(surface);
        let mods = Modifiers::default();

        assert!(!handle_touch_down(
            &mut state,
            other_surface,
            4,
            1.0,
            2.0,
            1.0,
            mods
        ));
        assert!(!handle_touch_down(
            &mut state, surface, -1, 1.0, 2.0, 1.0, mods
        ));
        assert!(!handle_touch_down(
            &mut state,
            surface,
            3,
            f32::NAN,
            2.0,
            1.0,
            mods
        ));
        assert!(!handle_touch_down(
            &mut state, surface, 3, 1.0, 2.0, 0.5, mods
        ));
        assert!(!handle_touch_motion(&mut state, 3, 4.0, 5.0, 1.0));
        assert!(!handle_touch_up(&mut state, 3, mods));
        assert!(state.events.is_empty());

        assert!(handle_touch_down(
            &mut state, surface, 3, 5.0, 6.0, 1.0, mods
        ));
        assert!(handle_touch_motion(&mut state, 3, 8.0, 9.0, 1.0));
        let before_duplicate = state.events.len();
        assert!(!handle_touch_down(
            &mut state, surface, 3, 50.0, 60.0, 1.0, mods
        ));
        assert_eq!(
            state.events.len(),
            before_duplicate,
            "重复 down 不得重置活动触摸或产生第二个 PointerDown"
        );
        assert!(handle_touch_up(&mut state, 3, mods));
        assert_eq!(
            state.events,
            vec![
                RawEvent::PointerDown {
                    pointer: PointerId::new(4),
                    kind: PointerKind::Touch,
                    x: 5.0,
                    y: 6.0,
                    button: MouseButton::Left,
                    mods,
                },
                RawEvent::PointerMove {
                    pointer: PointerId::new(4),
                    kind: PointerKind::Touch,
                    x: 8.0,
                    y: 9.0,
                },
                RawEvent::PointerUp {
                    pointer: PointerId::new(4),
                    kind: PointerKind::Touch,
                    x: 8.0,
                    y: 9.0,
                    button: MouseButton::Left,
                    mods,
                },
            ],
            "重复 down 被拒绝后 up 仍使用最后一次合法 motion 位置"
        );
        assert!(!handle_touch_up(&mut state, 3, mods));
        assert!(!handle_touch_motion(&mut state, 3, 10.0, 11.0, 1.0));
        assert_eq!(state.events.len(), 3);
    }

    #[test]
    fn touch_multiple_contacts_cancel_clears_active_set_in_stable_order() {
        let surface = test_object_id(9);
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        state.surface_id = Some(surface);
        let mods = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };

        assert!(handle_touch_down(
            &mut state, surface, 9, 9.0, 90.0, 1.0, mods
        ));
        assert!(handle_touch_down(
            &mut state, surface, 2, 2.0, 20.0, 1.0, mods
        ));
        assert!(handle_touch_down(
            &mut state, surface, 1, 1.0, 10.0, 1.0, mods
        ));
        assert!(handle_touch_motion(&mut state, 9, 10.0, 91.0, 1.0));
        assert!(handle_touch_up(&mut state, 2, mods));
        state.events.clear();

        cancel_touch_contacts(&mut state);
        assert_eq!(
            state.events,
            vec![
                RawEvent::PointerCancel {
                    pointer: PointerId::new(2),
                    kind: PointerKind::Touch,
                    x: 1.0,
                    y: 10.0,
                },
                RawEvent::PointerCancel {
                    pointer: PointerId::new(10),
                    kind: PointerKind::Touch,
                    x: 10.0,
                    y: 91.0,
                },
            ],
            "cancel 必须覆盖全部仍活动触摸，并按原始 ID 稳定排序"
        );
        assert!(!handle_touch_motion(&mut state, 9, 12.0, 92.0, 1.0));
        assert!(!handle_touch_up(&mut state, 9, mods));
        assert_eq!(state.events.len(), 2);

        state.events.clear();
        cancel_touch_contacts(&mut state);
        assert!(state.events.is_empty(), "重复 cancel 必须幂等");
        assert!(handle_touch_down(
            &mut state, surface, 1, 3.0, 4.0, 1.0, mods
        ));
        assert_eq!(
            state.events,
            vec![RawEvent::PointerDown {
                pointer: PointerId::new(2),
                kind: PointerKind::Touch,
                x: 3.0,
                y: 4.0,
                button: MouseButton::Left,
                mods,
            }],
            "cancel 释放的活动 ID 必须可重新使用"
        );
    }

    fn popup_layer(
        id: &str,
        rect: Rect,
        anchor: Rect,
        z_index: u32,
        native: bool,
    ) -> NativePopupLayer {
        NativePopupLayer {
            id: id.to_string(),
            rect,
            anchor,
            z_index,
            modal: false,
            wants_focus: false,
            native,
        }
    }

    fn popup_stack(
        generation: u64,
        layers: Vec<NativePopupLayer>,
        modal_present: bool,
    ) -> NativePopupStack {
        NativePopupStack {
            generation,
            layers,
            focus_owner: PopupFocusOwner::Main,
            pointer_owner: PopupPointerOwner::Main,
            ime_anchor: None,
            modal_present,
        }
    }

    #[test]
    fn native_popup_plan_accepts_only_contiguous_native_suffix() {
        assert_eq!(select_native_popup_plan(None), NativePopupPlan::NoStack);
        assert_eq!(
            select_native_popup_plan(Some(popup_stack(4, Vec::new(), true))),
            NativePopupPlan::Modal { generation: 4 }
        );
        assert_eq!(
            select_native_popup_plan(Some(popup_stack(5, Vec::new(), false))),
            NativePopupPlan::NoSurface { generation: 5 }
        );

        let base = Rect::new(20.0, 20.0, 80.0, 20.0);
        let rect = Rect::new(20.0, 40.0, 120.0, 120.0);
        let layers = vec![
            popup_layer("overlay", rect, base, 0, false),
            popup_layer("native-a", rect, base, 1, true),
            popup_layer("native-b", rect, base, 2, true),
        ];
        assert_eq!(
            select_native_popup_plan(Some(popup_stack(6, layers.clone(), false))),
            NativePopupPlan::Surfaces {
                generation: 6,
                layers: layers[1..].to_vec(),
                focus_owner: PopupFocusOwner::Main,
                has_overlay: true,
            }
        );
        assert_eq!(
            select_native_popup_plan(Some(popup_stack(7, layers[..1].to_vec(), false))),
            NativePopupPlan::NoSurface { generation: 7 }
        );
    }

    #[test]
    fn native_popup_plan_fails_closed_on_duplicate_order_gap_or_overflow() {
        let base = Rect::new(20.0, 20.0, 80.0, 20.0);
        let rect = Rect::new(20.0, 40.0, 120.0, 120.0);

        let duplicate = vec![
            popup_layer("dup", rect, base, 0, true),
            popup_layer("dup", rect, base, 1, true),
        ];
        assert!(matches!(
            select_native_popup_plan(Some(popup_stack(1, duplicate, false))),
            NativePopupPlan::FailClosed { reason } if reason.contains("重复")
        ));

        let bad_z = vec![popup_layer("bad-z", rect, base, 2, true)];
        assert!(matches!(
            select_native_popup_plan(Some(popup_stack(2, bad_z, false))),
            NativePopupPlan::FailClosed { reason } if reason.contains("z_index")
        ));

        let gap = vec![
            popup_layer("a", rect, base, 0, true),
            popup_layer("b", rect, base, 1, false),
            popup_layer("c", rect, base, 2, true),
        ];
        assert!(matches!(
            select_native_popup_plan(Some(popup_stack(3, gap, false))),
            NativePopupPlan::FailClosed { reason } if reason.contains("连续后缀")
        ));

        let overflow = (0..=MAX_NATIVE_POPUP_LAYERS)
            .map(|index| popup_layer(&format!("p{index}"), rect, base, index as u32, true))
            .collect();
        assert!(matches!(
            select_native_popup_plan(Some(popup_stack(4, overflow, false))),
            NativePopupPlan::FailClosed { reason } if reason.contains("上限")
        ));
    }

    fn popup_grab_layer(id: &str) -> NativePopupLayer {
        NativePopupLayer {
            id: id.to_string(),
            rect: Rect::new(200.0, 200.0, 120.0, 120.0),
            anchor: Rect::new(200.0, 180.0, 80.0, 20.0),
            z_index: 0,
            modal: false,
            wants_focus: true,
            native: true,
        }
    }

    #[test]
    fn grab_policy_accepts_focusable_native_popup_with_all_identity_checks() {
        let layer = popup_grab_layer("popup");
        let layers = [layer.clone()];
        let focus_owner = PopupFocusOwner::Popup("popup".to_string());
        let surface = test_object_id(90);
        let record = PopupTokenRecord {
            generation: 7,
            surface,
            grab_serial: None,
        };
        let base = PopupGrabPolicy {
            plan_generation: 7,
            token_record: Some(record),
            target_surface: surface,
            layers: &layers,
            target_index: 0,
            has_overlay: false,
            modal_present: false,
            focus_owner: &focus_owner,
            target_layer_id: "popup",
            parent: PopupGrabParent::Main,
            another_popup_grabbing: false,
            seat_available: true,
            serial: Some(42),
            mapped: false,
        };
        assert_eq!(
            decide_popup_grab(base),
            PopupGrabDecision::Request { serial: 42 }
        );

        let mut policy = base;
        policy.mapped = true;
        assert_eq!(
            decide_popup_grab(policy),
            PopupGrabDecision::Skip(PopupGrabDeny::AlreadyMapped)
        );

        policy = base;
        policy.token_record = None;
        assert_eq!(
            decide_popup_grab(policy),
            PopupGrabDecision::Skip(PopupGrabDeny::SurfaceMismatch)
        );

        policy = base;
        policy.token_record = Some(PopupTokenRecord {
            generation: 6,
            ..record
        });
        assert_eq!(
            decide_popup_grab(policy),
            PopupGrabDecision::Skip(PopupGrabDeny::GenerationMismatch)
        );

        policy = base;
        policy.token_record = Some(PopupTokenRecord {
            surface: test_object_id(91),
            ..record
        });
        assert_eq!(
            decide_popup_grab(policy),
            PopupGrabDecision::Skip(PopupGrabDeny::SurfaceMismatch)
        );

        policy = base;
        policy.token_record = Some(PopupTokenRecord {
            grab_serial: Some(9),
            ..record
        });
        assert_eq!(
            decide_popup_grab(policy),
            PopupGrabDecision::Skip(PopupGrabDeny::AlreadyRequested)
        );

        policy = base;
        policy.modal_present = true;
        assert_eq!(
            decide_popup_grab(policy),
            PopupGrabDecision::Skip(PopupGrabDeny::ModalPresent)
        );

        policy = base;
        policy.has_overlay = true;
        assert_eq!(
            decide_popup_grab(policy),
            PopupGrabDecision::Skip(PopupGrabDeny::OverlayPresent)
        );

        let empty_layers: [NativePopupLayer; 0] = [];
        policy = base;
        policy.layers = &empty_layers;
        assert_eq!(
            decide_popup_grab(policy),
            PopupGrabDecision::Skip(PopupGrabDeny::EmptyLayers)
        );

        policy = base;
        policy.another_popup_grabbing = true;
        assert_eq!(
            decide_popup_grab(policy),
            PopupGrabDecision::Skip(PopupGrabDeny::AnotherPopupGrabbing)
        );

        policy = base;
        policy.target_index = 9;
        assert_eq!(
            decide_popup_grab(policy),
            PopupGrabDecision::Skip(PopupGrabDeny::TargetLayerMissing)
        );

        let mut non_native = layer.clone();
        non_native.native = false;
        let non_native_layers = [non_native];
        policy = base;
        policy.layers = &non_native_layers;
        assert_eq!(
            decide_popup_grab(policy),
            PopupGrabDecision::Skip(PopupGrabDeny::TargetNotNative)
        );

        policy = base;
        policy.target_layer_id = "other";
        assert_eq!(
            decide_popup_grab(policy),
            PopupGrabDecision::Skip(PopupGrabDeny::TargetLayerMismatch)
        );

        let mut modal_layer = layer.clone();
        modal_layer.modal = true;
        let modal_layers = [modal_layer];
        policy = base;
        policy.layers = &modal_layers;
        assert_eq!(
            decide_popup_grab(policy),
            PopupGrabDecision::Skip(PopupGrabDeny::TargetModal)
        );

        let mut non_focusable = layer.clone();
        non_focusable.wants_focus = false;
        let non_focusable_layers = [non_focusable];
        policy = base;
        policy.layers = &non_focusable_layers;
        assert_eq!(
            decide_popup_grab(policy),
            PopupGrabDecision::Skip(PopupGrabDeny::TargetNotFocusable)
        );

        let main_owner = PopupFocusOwner::Main;
        policy = base;
        policy.focus_owner = &main_owner;
        assert_eq!(
            decide_popup_grab(policy),
            PopupGrabDecision::Skip(PopupGrabDeny::FocusOwnerMismatch)
        );

        let other_owner = PopupFocusOwner::Popup("other".to_string());
        policy = base;
        policy.focus_owner = &other_owner;
        assert_eq!(
            decide_popup_grab(policy),
            PopupGrabDecision::Skip(PopupGrabDeny::FocusOwnerMismatch)
        );

        policy = base;
        policy.parent = PopupGrabParent::Popup {
            active: false,
            surface_matches: true,
            grabbing: true,
            topmost_grabbing: true,
        };
        assert_eq!(
            decide_popup_grab(policy),
            PopupGrabDecision::Skip(PopupGrabDeny::ParentMissing)
        );

        policy = base;
        policy.parent = PopupGrabParent::Popup {
            active: true,
            surface_matches: false,
            grabbing: true,
            topmost_grabbing: true,
        };
        assert_eq!(
            decide_popup_grab(policy),
            PopupGrabDecision::Skip(PopupGrabDeny::ParentSurfaceMismatch)
        );

        policy = base;
        policy.parent = PopupGrabParent::Popup {
            active: true,
            surface_matches: true,
            grabbing: false,
            topmost_grabbing: false,
        };
        assert_eq!(
            decide_popup_grab(policy),
            PopupGrabDecision::Skip(PopupGrabDeny::ParentNotGrabbing)
        );

        policy = base;
        policy.parent = PopupGrabParent::Popup {
            active: true,
            surface_matches: true,
            grabbing: true,
            topmost_grabbing: false,
        };
        assert_eq!(
            decide_popup_grab(policy),
            PopupGrabDecision::Skip(PopupGrabDeny::ParentNotTopmostGrabbing)
        );

        policy = base;
        policy.seat_available = false;
        assert_eq!(
            decide_popup_grab(policy),
            PopupGrabDecision::Skip(PopupGrabDeny::SeatUnavailable)
        );

        policy = base;
        policy.serial = None;
        assert_eq!(
            decide_popup_grab(policy),
            PopupGrabDecision::Skip(PopupGrabDeny::SerialUnavailable)
        );
    }

    #[test]
    fn grab_policy_allows_nested_top_popup_only_when_parent_has_explicit_grab() {
        let mut parent = popup_grab_layer("menu");
        parent.z_index = 0;
        let mut child = popup_grab_layer("submenu");
        child.z_index = 1;
        let layers = [parent, child];
        let focus_owner = PopupFocusOwner::Popup("submenu".to_string());
        let surface = test_object_id(91);
        let base = PopupGrabPolicy {
            plan_generation: 8,
            token_record: Some(PopupTokenRecord {
                generation: 8,
                surface,
                grab_serial: None,
            }),
            target_surface: surface,
            layers: &layers,
            target_index: 1,
            has_overlay: false,
            modal_present: false,
            focus_owner: &focus_owner,
            target_layer_id: "submenu",
            parent: PopupGrabParent::Popup {
                active: true,
                surface_matches: true,
                grabbing: true,
                topmost_grabbing: true,
            },
            another_popup_grabbing: true,
            seat_available: true,
            serial: Some(43),
            mapped: false,
        };
        assert_eq!(
            decide_popup_grab(base),
            PopupGrabDecision::Request { serial: 43 }
        );

        let mut policy = base;
        policy.parent = PopupGrabParent::Popup {
            active: true,
            surface_matches: true,
            grabbing: false,
            topmost_grabbing: false,
        };
        assert_eq!(
            decide_popup_grab(policy),
            PopupGrabDecision::Skip(PopupGrabDeny::ParentNotGrabbing)
        );

        policy = base;
        policy.parent = PopupGrabParent::Popup {
            active: true,
            surface_matches: true,
            grabbing: true,
            topmost_grabbing: false,
        };
        assert_eq!(
            decide_popup_grab(policy),
            PopupGrabDecision::Skip(PopupGrabDeny::ParentNotTopmostGrabbing)
        );

        policy = base;
        policy.parent = PopupGrabParent::Main;
        policy.another_popup_grabbing = false;
        assert_eq!(
            decide_popup_grab(policy),
            PopupGrabDecision::Request { serial: 43 },
            "无其他 grabbing 弹层时，主表面兄弟层仍可独立请求 grab"
        );

        policy.another_popup_grabbing = true;
        assert_eq!(
            decide_popup_grab(policy),
            PopupGrabDecision::Skip(PopupGrabDeny::AnotherPopupGrabbing)
        );
    }

    #[test]
    fn popup_grab_decision_consumes_serial_only_when_applied() {
        let surface = test_object_id(90);
        let mut state = test_state(None);
        state.surface_id = Some(test_object_id(1));
        state.popup_tokens.insert(
            5,
            PopupTokenRecord {
                generation: 7,
                surface,
                grab_serial: None,
            },
        );
        state.grab_input_serial = Some(42);

        assert_eq!(
            apply_popup_grab_decision(
                &mut state,
                5,
                PopupGrabDecision::Skip(PopupGrabDeny::SeatUnavailable)
            ),
            None
        );
        assert_eq!(
            state.grab_input_serial,
            Some(42),
            "策略拒绝时不得消费 serial，保留原有可尝试路径"
        );
        assert!(!state.has_grabbing_popup());

        assert_eq!(
            apply_popup_grab_decision(&mut state, 5, PopupGrabDecision::Request { serial: 41 }),
            None
        );
        assert_eq!(
            state.grab_input_serial,
            Some(42),
            "过期的决策 serial 不得消费当前窗口 serial"
        );

        assert_eq!(
            apply_popup_grab_decision(&mut state, 99, PopupGrabDecision::Request { serial: 42 }),
            None
        );
        assert_eq!(
            state.grab_input_serial,
            Some(42),
            "token 缺失时不得消费 serial"
        );

        assert_eq!(
            apply_popup_grab_decision(&mut state, 5, PopupGrabDecision::Request { serial: 42 }),
            Some(42)
        );
        assert_eq!(state.grab_input_serial, None, "发送 grab 后必须消费 serial");
        assert!(state.has_grabbing_popup());
        assert!(state
            .popup_tokens
            .get(&5)
            .is_some_and(|record| record.grab_serial == Some(42)));

        assert_eq!(
            apply_popup_grab_decision(&mut state, 5, PopupGrabDecision::Request { serial: 42 }),
            None,
            "同一 token 不得重复消费或再次 grab"
        );
        assert_eq!(state.grab_input_serial.take(), None);

        state.grab_input_serial = Some(43);
        assert_eq!(
            apply_popup_grab_decision(&mut state, 5, PopupGrabDecision::Request { serial: 43 }),
            None,
            "已完成 grab 的 token 不得吞掉后续新 serial"
        );
        assert_eq!(state.grab_input_serial, Some(43));
    }

    #[test]
    fn keyboard_leave_defers_grabbing_popups_to_popup_done() {
        let main = test_object_id(1);
        let popup = test_object_id(2);

        assert_eq!(
            keyboard_leave_decision(Some(main), main, true, false),
            KeyboardLeaveDecision::DismissPopups
        );
        assert_eq!(
            keyboard_leave_decision(Some(main), main, true, true),
            KeyboardLeaveDecision::KeepPopups,
            "有 grabbing popup 时键盘 leave 不得关闭整个弹层栈"
        );
        assert_eq!(
            keyboard_leave_decision(Some(popup), main, true, true),
            KeyboardLeaveDecision::IgnoreStaleSurface,
            "旧表面的延迟 leave 不得覆盖当前弹层键盘焦点"
        );
        assert_eq!(
            keyboard_leave_decision(None, main, true, false),
            KeyboardLeaveDecision::DismissPopups,
            "旧的无 grab 路径保留 leave 兜底关闭"
        );
        assert_eq!(
            keyboard_leave_decision(Some(main), main, false, false),
            KeyboardLeaveDecision::KeepPopups
        );

        let mut state = test_state(None);
        state.popup_tokens.insert(
            2,
            PopupTokenRecord {
                generation: 1,
                surface: popup,
                grab_serial: None,
            },
        );
        assert!(!state.has_grabbing_popup());
        state.grab_input_serial = Some(50);
        assert!(state.consume_grab_serial_for_popup(2, 50));
        assert_eq!(state.grab_input_serial, None);
        assert!(!state.consume_grab_serial_for_popup(2, 50));
        state.grab_input_serial = Some(51);
        assert!(
            !state.consume_grab_serial_for_popup(2, 51),
            "token grab 只能登记一次"
        );
        assert_eq!(state.grab_input_serial, Some(51));
        assert!(state.has_grabbing_popup());
        state.popup_tokens.remove(&2);
        assert!(!state.has_grabbing_popup());
    }

    #[test]
    fn popup_geometry_places_relative_to_anchor_with_exact_offsets() {
        let below = plan_popup_geometry(
            Rect::new(200.0, 200.0, 120.0, 120.0),
            Rect::new(200.0, 180.0, 80.0, 20.0),
            (320, 240),
            1.0,
        )
        .expect("合法下方弹层");
        assert_eq!(
            below,
            PopupPlacement {
                logical_width: 120,
                logical_height: 120,
                physical_width: 120,
                physical_height: 120,
                anchor_rect: (200, 180, 80, 20),
                anchor: xdg_positioner::Anchor::BottomLeft,
                gravity: xdg_positioner::Gravity::BottomRight,
                constraint_adjustment: xdg_positioner::ConstraintAdjustment::FlipX
                    | xdg_positioner::ConstraintAdjustment::FlipY
                    | xdg_positioner::ConstraintAdjustment::SlideX
                    | xdg_positioner::ConstraintAdjustment::SlideY,
                offset: (0, 0),
            }
        );

        let scaled = plan_popup_geometry(
            Rect::new(150.0, 150.0, 180.0, 90.0),
            Rect::new(150.0, 120.0, 120.0, 30.0),
            (400, 300),
            1.5,
        )
        .expect("1.5 倍缩放弹层");
        assert_eq!(scaled.logical_width, 120);
        assert_eq!(scaled.logical_height, 60);
        assert_eq!(scaled.physical_width, 180);
        assert_eq!(scaled.physical_height, 90);
        assert_eq!(scaled.anchor_rect, (100, 80, 80, 20));
        assert_eq!(scaled.anchor, xdg_positioner::Anchor::BottomLeft);
        assert_eq!(scaled.gravity, xdg_positioner::Gravity::BottomRight);
        assert_eq!(scaled.offset, (0, 0));

        let right = plan_popup_geometry(
            Rect::new(0.0, 40.0, 80.0, 50.0),
            Rect::new(40.0, 20.0, 40.0, 20.0),
            (400, 300),
            1.0,
        )
        .expect("右对齐弹层");
        assert_eq!(right.anchor, xdg_positioner::Anchor::BottomRight);
        assert_eq!(right.gravity, xdg_positioner::Gravity::BottomLeft);
        assert_eq!(right.offset, (0, 0));

        let above = plan_popup_geometry(
            Rect::new(100.0, 100.0, 120.0, 80.0),
            Rect::new(100.0, 200.0, 80.0, 20.0),
            (400, 300),
            1.0,
        )
        .expect("上方弹层");
        assert_eq!(above.anchor, xdg_positioner::Anchor::TopLeft);
        assert_eq!(above.gravity, xdg_positioner::Gravity::TopRight);
        assert_eq!(above.offset, (0, -20));

        let point = plan_popup_geometry(
            Rect::new(10.0, 21.0, 20.0, 20.0),
            Rect::new(10.0, 20.0, 0.0, 0.0),
            (100, 100),
            1.0,
        )
        .expect("零尺寸锚点");
        assert_eq!(point.anchor_rect, (10, 20, 1, 1));
        assert_eq!(point.anchor, xdg_positioner::Anchor::BottomLeft);
        assert_eq!(point.gravity, xdg_positioner::Gravity::BottomRight);
        assert_eq!(point.offset, (0, 0));

        let clamped = plan_popup_geometry(
            Rect::new(20.0, 15.0, 20.0, 20.0),
            Rect::new(-10.0, -5.0, 30.0, 20.0),
            (100, 100),
            1.0,
        )
        .expect("部分越界锚点钳制");
        assert_eq!(clamped.anchor_rect, (0, 0, 20, 15));
        assert_eq!(clamped.offset, (20, 0));
    }

    #[test]
    fn popup_geometry_fails_closed_on_invalid_or_outside_inputs() {
        let anchor = Rect::new(20.0, 20.0, 40.0, 20.0);
        let rect = Rect::new(20.0, 40.0, 60.0, 60.0);
        assert!(plan_popup_geometry(rect, anchor, (0, 100), 1.0).is_err());
        assert!(plan_popup_geometry(rect, anchor, (100, 100), 0.5).is_err());
        assert!(plan_popup_geometry(
            Rect::new(f32::NAN, 40.0, 60.0, 60.0),
            anchor,
            (100, 100),
            1.0
        )
        .is_err());
        assert!(
            plan_popup_geometry(Rect::new(20.0, 40.0, 0.0, 60.0), anchor, (100, 100), 1.0).is_err()
        );
        assert!(
            plan_popup_geometry(rect, Rect::new(120.0, 0.0, 10.0, 10.0), (100, 100), 1.0).is_err()
        );
        assert!(
            plan_popup_geometry(rect, Rect::new(0.0, 0.0, -1.0, 10.0), (100, 100), 1.0).is_err()
        );
    }

    #[test]
    fn popup_parent_chain_uses_nearest_earlier_layer_containing_anchor() {
        let parent = popup_layer(
            "menu",
            Rect::new(200.0, 200.0, 120.0, 100.0),
            Rect::new(200.0, 180.0, 80.0, 20.0),
            0,
            true,
        );
        let nested = popup_layer(
            "submenu",
            Rect::new(220.0, 240.0, 100.0, 80.0),
            Rect::new(220.0, 220.0, 60.0, 20.0),
            1,
            true,
        );
        let sibling = popup_layer(
            "sibling",
            Rect::new(20.0, 40.0, 60.0, 50.0),
            Rect::new(20.0, 20.0, 40.0, 20.0),
            2,
            true,
        );
        let nested_under_menu = popup_layer(
            "other-submenu",
            Rect::new(210.0, 220.0, 60.0, 40.0),
            Rect::new(210.0, 210.0, 40.0, 10.0),
            3,
            true,
        );
        let layers = [parent, nested, sibling, nested_under_menu];
        assert_eq!(
            popup_parent_indices(&layers),
            vec![None, Some(0), None, Some(0)],
            "嵌套父链取最近几何包含层，不因中间独立兄弟层而失配"
        );

        let mut partial = layers[0].clone();
        partial.anchor = Rect::new(310.0, 290.0, 20.0, 20.0);
        assert!(!popup_anchor_within_parent(&layers[0], &partial));
        let edge = popup_layer(
            "edge",
            Rect::new(300.0, 280.0, 20.0, 20.0),
            Rect::new(300.0, 280.0, 20.0, 20.0),
            1,
            true,
        );
        assert!(
            popup_anchor_within_parent(&layers[0], &edge),
            "贴齐父弹层边界仍属于完整包含"
        );
        let mut invalid = layers[0].clone();
        invalid.anchor.x = f32::NAN;
        assert!(!popup_anchor_within_parent(&layers[0], &invalid));
    }

    #[test]
    fn popup_stack_geometry_rebases_nested_layers_onto_parent_surface() {
        let parent = popup_layer(
            "menu",
            Rect::new(300.0, 300.0, 180.0, 150.0),
            Rect::new(300.0, 270.0, 120.0, 30.0),
            0,
            true,
        );
        let child = popup_layer(
            "submenu",
            Rect::new(330.0, 360.0, 150.0, 120.0),
            Rect::new(330.0, 330.0, 90.0, 30.0),
            1,
            true,
        );
        let sibling = popup_layer(
            "sibling",
            Rect::new(30.0, 60.0, 90.0, 75.0),
            Rect::new(30.0, 30.0, 60.0, 30.0),
            2,
            true,
        );
        let layers = [parent, child, sibling];
        let (parents, placements) =
            plan_popup_stack_geometry(&layers, (400, 300), 1.5).expect("合法嵌套弹层几何");
        assert_eq!(parents, vec![None, Some(0), None]);

        assert_eq!(placements[0].logical_width, 120);
        assert_eq!(placements[0].logical_height, 100);
        assert_eq!(placements[0].anchor_rect, (200, 180, 80, 20));
        assert_eq!(placements[0].offset, (0, 0));

        assert_eq!(placements[1].logical_width, 100);
        assert_eq!(placements[1].logical_height, 80);
        assert_eq!(placements[1].physical_width, 150);
        assert_eq!(placements[1].physical_height, 120);
        assert_eq!(
            placements[1].anchor_rect,
            (20, 20, 60, 20),
            "子弹层锚点必须减去父弹层原点并换算到父表面逻辑坐标"
        );
        assert_eq!(placements[1].offset, (0, 0));
        assert_eq!(placements[1].anchor, xdg_positioner::Anchor::BottomLeft);
        assert_eq!(placements[1].gravity, xdg_positioner::Gravity::BottomRight);

        assert_eq!(
            placements[2].anchor_rect,
            (20, 20, 40, 20),
            "未嵌套的兄弟层保持主窗口坐标系"
        );
    }

    #[test]
    fn popup_reposition_policy_requires_v3_mapped_same_geometry_family() {
        assert!(can_reposition_popup_geometry(
            3, true, true, true, true, true, true
        ));
        assert!(can_reposition_popup_geometry(
            6, true, true, true, true, true, true
        ));
        assert!(!can_reposition_popup_geometry(
            2, true, true, true, true, true, true
        ));
        assert!(!can_reposition_popup_geometry(
            3, false, true, true, true, true, true
        ));
        assert!(!can_reposition_popup_geometry(
            3, true, false, true, true, true, true
        ));
        assert!(!can_reposition_popup_geometry(
            3, true, true, false, true, true, true
        ));
        assert!(!can_reposition_popup_geometry(
            3, true, true, true, false, true, true
        ));
        assert!(!can_reposition_popup_geometry(
            3, true, true, true, true, false, true
        ));
        assert!(!can_reposition_popup_geometry(
            3, true, true, true, true, true, false
        ));
    }

    #[test]
    fn dnd_action_negotiation_is_copy_only_and_version_safe() {
        let copy_or_move = DndAction::Copy | DndAction::Move;
        assert!(dnd_enter_can_accept_copy(1, None));
        assert!(dnd_enter_can_accept_copy(2, None));
        assert!(!dnd_enter_can_accept_copy(3, None));
        assert!(!dnd_enter_can_accept_copy(3, Some(DndAction::Move)));
        assert!(!dnd_enter_can_accept_copy(3, Some(DndAction::Ask)));
        assert!(dnd_enter_can_accept_copy(3, Some(DndAction::Copy)));
        assert!(dnd_enter_can_accept_copy(3, Some(copy_or_move)));

        assert!(dnd_drop_can_receive_copy(1, None, true));
        assert!(dnd_drop_can_receive_copy(2, Some(DndAction::Move), true));
        assert!(!dnd_drop_can_receive_copy(1, None, false));
        assert!(!dnd_drop_can_receive_copy(3, None, true));
        assert!(!dnd_drop_can_receive_copy(3, Some(DndAction::Move), true));
        assert!(!dnd_drop_can_receive_copy(3, Some(DndAction::Ask), true));
        assert!(dnd_drop_can_receive_copy(3, Some(DndAction::Copy), true));
        assert!(!dnd_drop_can_receive_copy(3, Some(DndAction::Copy), false));
        assert!(!dnd_drop_must_finish(2, Some(DndAction::Copy)));
        assert!(!dnd_drop_must_finish(3, Some(DndAction::Move)));
        assert!(dnd_drop_must_finish(3, Some(DndAction::Copy)));
    }

    #[test]
    fn surface_point_translation_uses_main_and_popup_origins() {
        let main = test_object_id(9);
        let popup = test_object_id(11);
        let unknown = test_object_id(12);
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        state.surface_id = Some(main);
        state.popup_surface_origins.insert(
            popup,
            PopupOrigin {
                x: 150.0,
                y: 80.0,
                scale: 1.5,
            },
        );

        assert_eq!(
            state.translate_surface_point(main, 10.0, 20.0, 2.0),
            Some((20.0, 40.0))
        );
        assert_eq!(
            state.translate_surface_point(popup, 10.0, 20.0, 2.0),
            Some((165.0, 110.0)),
            "弹层局部坐标必须按自己的 configure 原点与 scale 投影"
        );
        assert_eq!(state.translate_surface_point(unknown, 1.0, 2.0, 2.0), None);
        assert_eq!(
            state.translate_surface_point(popup, f32::NAN, 2.0, 2.0),
            None
        );
        assert_eq!(state.translate_surface_point(main, 1.0, 2.0, 0.5), None);

        state.scale = 2.0;
        assert_eq!(state.translate_dnd_point(main, 10.0, 20.0), (20.0, 40.0));
        assert_eq!(state.translate_dnd_point(popup, 10.0, 20.0), (165.0, 110.0));
        assert_eq!(
            state.translate_dnd_point(unknown, 3.0, 4.0),
            (6.0, 8.0),
            "未知表面保守回退主窗口 scale，不猜测其他表面原点"
        );
    }

    #[test]
    fn touch_translates_popup_surface_and_cancels_only_that_surface() {
        let main = test_object_id(9);
        let popup = test_object_id(11);
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        state.surface_id = Some(main);
        state.popup_surface_origins.insert(
            popup,
            PopupOrigin {
                x: 300.0,
                y: 270.0,
                scale: 1.5,
            },
        );
        let mods = Modifiers::default();

        assert!(handle_touch_down(&mut state, main, 1, 4.0, 6.0, 1.5, mods));
        assert!(handle_touch_down(
            &mut state, popup, 2, 10.0, 20.0, 1.5, mods
        ));
        assert!(handle_touch_motion(&mut state, 2, 12.0, 22.0, 1.5));
        assert_eq!(
            state.events,
            vec![
                RawEvent::PointerDown {
                    pointer: PointerId::new(2),
                    kind: PointerKind::Touch,
                    x: 6.0,
                    y: 9.0,
                    button: MouseButton::Left,
                    mods,
                },
                RawEvent::PointerDown {
                    pointer: PointerId::new(3),
                    kind: PointerKind::Touch,
                    x: 315.0,
                    y: 300.0,
                    button: MouseButton::Left,
                    mods,
                },
                RawEvent::PointerMove {
                    pointer: PointerId::new(3),
                    kind: PointerKind::Touch,
                    x: 318.0,
                    y: 303.0,
                },
            ]
        );

        state.events.clear();
        cancel_touch_contacts_for_surface(&mut state, popup);
        assert!(handle_touch_motion(&mut state, 1, 8.0, 10.0, 1.5));
        assert!(handle_touch_up(&mut state, 1, mods));
        assert_eq!(
            state.events,
            vec![
                RawEvent::PointerCancel {
                    pointer: PointerId::new(3),
                    kind: PointerKind::Touch,
                    x: 318.0,
                    y: 303.0,
                },
                RawEvent::PointerMove {
                    pointer: PointerId::new(2),
                    kind: PointerKind::Touch,
                    x: 12.0,
                    y: 15.0,
                },
                RawEvent::PointerUp {
                    pointer: PointerId::new(2),
                    kind: PointerKind::Touch,
                    x: 12.0,
                    y: 15.0,
                    button: MouseButton::Left,
                    mods,
                },
            ],
            "销毁/回退弹层只取消该表面上的触摸，主窗口触摸保持原身份与坐标"
        );
        assert!(!state.touch_targets.contains_key(&2));
    }

    const KEYMAP_TEST_DE: &str = r#"
    xkb_keymap {
        xkb_keycodes "test" {
            <ESC> = 9;
            <AE12> = 21;
            <AD01> = 24;
            <AD03> = 26;
            <LFSH> = 50;
            <RALT> = 108;
        };
        xkb_types "test" {
            virtual_modifiers LevelThree;
            type "ONE_LEVEL" { modifiers= none; };
            type "TWO_LEVEL" { modifiers= Shift; map[Shift]= 2; };
            type "ALPHABETIC" {
                modifiers= Shift+Lock;
                map[Shift]= 2;
                map[Lock]= 2;
            };
            type "FOUR_LEVEL_SEMIALPHABETIC" {
                modifiers= Shift+Lock+LevelThree;
                map[Shift]= 2;
                map[Lock]= 2;
                map[LevelThree]= 3;
                map[Shift+LevelThree]= 4;
                map[Lock+LevelThree]= 3;
                preserve[Lock+LevelThree]= Lock;
                map[Shift+Lock+LevelThree]= 4;
                preserve[Shift+Lock+LevelThree]= Lock;
            };
        };
        xkb_compatibility "test" {};
        xkb_symbols "test" {
            key <ESC> { [ Escape ] };
            key <AE12> { [ dead_acute, dead_grave ] };
            key <AD01> { [ q, Q, at, Greek_OMEGA ] };
            key <AD03> { [ e, E, EuroSign, EuroSign ] };
            key <LFSH> { [ Shift_L ] };
            key <RALT> { type= "ONE_LEVEL", [ ISO_Level3_Shift ] };
        };
    };
    "#;

    const SHIFT: u32 = 1 << 0;
    const LOCK: u32 = 1 << 1;
    const LEVEL3: u32 = 1 << 7;

    fn test_state(keymap: Option<XkbKeymap>) -> State {
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        state.keymap = keymap;
        state.repeat_delay_ms = 0;
        state
    }

    fn click_key(state: &mut State, keycode: u32, now: Instant) {
        handle_key_press(state, keycode, now);
        handle_key_release(state, keycode);
    }

    fn assert_click_char(
        state: &mut State,
        keycode: u32,
        expected: char,
        expected_mods: Modifiers,
    ) {
        state.events.clear();
        let now = Instant::now();
        handle_key_press(state, keycode, now);
        handle_key_release(state, keycode);
        assert_eq!(
            state.events,
            vec![
                RawEvent::KeyDown {
                    key: Key::Char(expected),
                    mods: expected_mods,
                    repeat: false,
                },
                RawEvent::KeyUp {
                    key: Key::Char(expected),
                    mods: expected_mods,
                },
            ]
        );
    }

    struct NoopHost;

    impl Host for NoopHost {
        fn idle(&mut self, _tree: &mut UiTree) {}

        fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
            false
        }
    }

    struct CursorGrid {
        id: &'static str,
        rect: Rect,
    }

    impl CursorGrid {
        fn new(id: &'static str) -> Self {
            Self {
                id,
                rect: Rect::ZERO,
            }
        }
    }

    impl Widget for CursorGrid {
        fn id(&self) -> &str {
            self.id
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.max
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn cursor_at(&self, pos: Pos) -> Cursor {
            let column = (((pos.x - self.rect.x) / (self.rect.w / 3.0).max(1.0)) as usize).min(2);
            let row = usize::from(pos.y >= self.rect.y + self.rect.h * 0.5);
            match (row, column) {
                (0, 0) => Cursor::Default,
                (0, 1) => Cursor::Pointer,
                (0, 2) => Cursor::Text,
                (1, 0) => Cursor::ResizeHorizontal,
                (1, 1) => Cursor::ResizeVertical,
                _ => Cursor::Grab,
            }
        }
    }

    struct FixedPopup {
        id: &'static str,
        size: Size,
        rect: Rect,
        focusable: bool,
    }

    impl FixedPopup {
        fn new(id: &'static str, size: Size) -> Self {
            Self {
                id,
                size,
                rect: Rect::ZERO,
                focusable: false,
            }
        }

        fn focusable(id: &'static str, size: Size) -> Self {
            Self {
                id,
                size,
                rect: Rect::ZERO,
                focusable: true,
            }
        }
    }

    impl Widget for FixedPopup {
        fn id(&self) -> &str {
            self.id
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            _constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            self.size
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn focusable(&self) -> bool {
            self.focusable
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    fn xdotool(args: &[&str]) -> String {
        let output = ProcessCommand::new("xdotool")
            .args(args)
            .output()
            .unwrap_or_else(|error| panic!("真实 Wayland 光标冒烟需要 xdotool：{error}"));
        assert!(
            output.status.success(),
            "xdotool {:?} 失败：{}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn weston_x11_window() -> (String, u32, u32) {
        let ids = xdotool(&["search", "--onlyvisible", "--class", "Weston Compositor"]);
        let id = ids
            .lines()
            .next()
            .expect("未找到 Weston 的 X11 后端窗口")
            .to_string();
        let geometry = xdotool(&["getwindowgeometry", "--shell", &id]);
        let mut width = None;
        let mut height = None;
        for line in geometry.lines() {
            if let Some(value) = line.strip_prefix("WIDTH=") {
                width = value.trim().parse::<u32>().ok();
            }
            if let Some(value) = line.strip_prefix("HEIGHT=") {
                height = value.trim().parse::<u32>().ok();
            }
        }
        (
            id,
            width.expect("xdotool 未返回 Weston 窗口宽度"),
            height.expect("xdotool 未返回 Weston 窗口高度"),
        )
    }

    fn cursor_base_hotspot(cursor: Cursor) -> (i32, i32) {
        match cursor {
            Cursor::Default => (2, 2),
            Cursor::Pointer => (11, 2),
            Cursor::Text | Cursor::ResizeHorizontal | Cursor::ResizeVertical | Cursor::Grab => {
                (12, 12)
            }
        }
    }

    fn wait_for_cursor_shape(window: &mut WaylandWindow, tree: &mut UiTree, expected: Cursor) {
        let mut host = NoopHost;
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let _ = window.wait_events(20);
            assert!(
                !window.take_forced_close(),
                "等待 {expected:?} 光标时窗口被强制关闭：{:?}",
                window.capabilities()
            );
            window.after_frame(tree, &mut host);
            let protocol = window.state.cursor_shape_device.is_some();
            if window.state.pointer_focus
                && window.state.cursor_applied == Some(expected)
                && (protocol || window.cursor_surfaces[cursor::cursor_index(expected)].is_some())
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "4 秒内未应用 {expected:?} 光标：caps={:?} last={:?} applied={:?}",
                window.capabilities(),
                window.state.last_pointer,
                window.state.cursor_applied
            );
        }
        let caps = window.capabilities();
        assert_eq!(caps.cursor_shape, Some(expected));
        let protocol = window.state.cursor_shape_device.is_some();
        if protocol {
            assert!(
                window.cursor_surfaces.iter().all(Option::is_none),
                "compositor 枚举光标不得混用客户端 wl_shm 光标表面"
            );
            return;
        }
        let surface = window.cursor_surfaces[cursor::cursor_index(expected)]
            .as_ref()
            .expect("已应用光标必须保留对应表面");
        let target_size = 24u32 * window.cursor_scale;
        assert!(target_size <= 256, "Xvfb 冒烟不应进入 256px 上限");
        assert_eq!(
            (surface.buffer.width, surface.buffer.height),
            (target_size, target_size)
        );
        assert_eq!(
            (surface.hotspot_x, surface.hotspot_y),
            cursor_base_hotspot(expected)
        );
    }

    fn wait_for_frame_ack(window: &mut WaylandWindow) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && window.capabilities().frames_acknowledged == 0 {
            let _ = window.wait_events(20);
            assert!(
                !window.take_forced_close(),
                "等待首帧回调时窗口被强制关闭：{:?}",
                window.capabilities()
            );
        }
        assert!(
            window.capabilities().frames_acknowledged >= 1,
            "3 秒内未收到首帧 frame callback：{:?}",
            window.capabilities()
        );
    }

    fn wait_for_native_popups_presented(
        window: &mut WaylandWindow,
        tree: &mut UiTree,
        previous_frames: u64,
        expected_count: usize,
    ) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let caps = window.capabilities();
            let presented = window.popup_entries.len() == expected_count
                && window
                    .popup_entries
                    .iter()
                    .all(|entry| entry.configured && entry.presented_once && !entry.needs_repaint);
            if caps.native_popups_active == expected_count as u32
                && caps.popup_frames_presented >= previous_frames + expected_count as u64
                && presented
            {
                return;
            }
            let _ = window.wait_events(20);
            assert!(
                !window.take_forced_close(),
                "等待原生弹层时窗口被强制关闭：{:?}",
                window.capabilities()
            );
            let _ = window.render(tree).expect("等待原生弹层时渲染失败");
            assert!(
                Instant::now() < deadline,
                "5 秒内原生弹层未完成 configure/ack/首帧：{:?}",
                window.capabilities()
            );
        }
    }

    fn wait_for_grab_serial(window: &mut WaylandWindow, label: &str) -> u32 {
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let _ = window.wait_events(20);
            if let Some(serial) = window.state.grab_input_serial {
                return serial;
            }
            assert!(
                Instant::now() < deadline,
                "4 秒内未记录{label}的用户输入 serial：{:?}",
                window.capabilities()
            );
        }
    }

    fn render_until_presented(window: &mut WaylandWindow, tree: &mut UiTree) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let outcome = window.render(tree).expect("等待主窗口上屏时渲染失败");
            assert!(
                !window.take_forced_close(),
                "等待主窗口上屏时被强制关闭：{:?}",
                window.capabilities()
            );
            if outcome == RenderOutcome::Presented {
                return;
            }
            assert_eq!(
                outcome,
                RenderOutcome::RetryScheduled {
                    after: Duration::from_millis(4),
                },
                "主窗口在上屏前不应返回其他结果"
            );
            let _ = window.wait_events(20);
            assert!(
                Instant::now() < deadline,
                "5 秒内主窗口未完成上屏：{:?}",
                window.capabilities()
            );
        }
    }

    fn is_key_or_text_event(event: &RawEvent) -> bool {
        matches!(
            event,
            RawEvent::KeyDown { .. } | RawEvent::KeyUp { .. } | RawEvent::Char { .. }
        )
    }

    fn settle_key_events(window: &mut WaylandWindow, duration: Duration) -> Vec<RawEvent> {
        let deadline = Instant::now() + duration;
        let mut events = Vec::new();
        while Instant::now() < deadline {
            if let Some(batch) = window.wait_events(10) {
                events.extend(batch.into_iter().filter(is_key_or_text_event));
            }
            assert!(
                !window.take_forced_close(),
                "等待键盘事件时窗口被强制关闭：{:?}",
                window.capabilities()
            );
        }
        events
    }

    fn collect_key_events(
        window: &mut WaylandWindow,
        minimum: usize,
        timeout: Duration,
    ) -> Vec<RawEvent> {
        let deadline = Instant::now() + timeout;
        let mut events = Vec::new();
        loop {
            if let Some(batch) = window.wait_events(20) {
                events.extend(batch.into_iter().filter(is_key_or_text_event));
            }
            assert!(
                !window.take_forced_close(),
                "等待键盘事件时窗口被强制关闭：{:?}",
                window.capabilities()
            );
            if events.len() >= minimum
                && window.state.pressed_keys.is_empty()
                && window.state.compose_pressed.is_empty()
            {
                events.extend(settle_key_events(window, Duration::from_millis(60)));
                return events;
            }
            assert!(
                Instant::now() < deadline,
                "等待键盘事件超时：events={events:?} caps={:?}",
                window.capabilities()
            );
        }
    }

    fn wait_for_german_keyboard_focus(window: &mut WaylandWindow) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let _ = window.wait_events(20);
            assert!(
                !window.take_forced_close(),
                "等待键盘焦点时窗口被强制关闭：{:?}",
                window.capabilities()
            );
            if window.state.keyboard_focus
                && window.state.keymap.is_some()
                && window.state.keymap_bytes > 0
                && window
                    .state
                    .keymap
                    .as_ref()
                    .and_then(|keymap| {
                        keymap::resolve_keysym(Some(keymap), 44, ModifierState::default())
                    })
                    .and_then(crate::keysym::keysym_to_char)
                    == Some('y')
            {
                return;
            }
        }
        panic!(
            "5 秒内未获得键盘焦点与 German keymap：caps={:?} keymap_loaded={}",
            window.capabilities(),
            window.state.keymap.is_some()
        );
    }

    fn present_first_frame(window: &mut WaylandWindow, title: &str) {
        let mut tree = UiTree::new(Box::new(Flex::column(title)));
        let (width, height) = window.viewport();
        tree.layout(Size::new(width as f32, height as f32), window.soft_mut());
        tree.invalidate_all();
        assert_eq!(
            window.render(&mut tree).expect("首帧渲染失败"),
            RenderOutcome::Presented,
            "{title} 首帧必须真正提交"
        );
    }

    fn clipboard_bridge(window: &WaylandWindow) -> Arc<crate::clipboard::ClipboardBridge> {
        Arc::clone(
            window
                .state
                .clipboard
                .as_ref()
                .expect("窗口没有登记剪贴板桥"),
        )
    }

    #[test]
    fn wake_pipe_notifies_and_drains_repeatedly() {
        let wake = WakePipe::new().expect("创建唤醒 pipe");
        let (read_fd, _) = wake.as_raw_fds();
        let mut fd = libc::pollfd {
            fd: read_fd,
            events: libc::POLLIN,
            revents: 0,
        };
        for _ in 0..3 {
            assert_eq!(unsafe { libc::poll(&mut fd, 1, 0) }, 0);
            wake.wake();
            assert_eq!(
                unsafe { libc::poll(&mut fd, 1, 1000) },
                1,
                "wake 必须让 poll 就绪"
            );
            wake.drain();
            assert_eq!(
                unsafe { libc::poll(&mut fd, 1, 0) },
                0,
                "drain 后不应遗留可读字节"
            );
        }
    }

    #[test]
    fn read_all_fd_reports_eof_truncation_and_timeout_explicitly() {
        let (read_fd, write_fd) = create_pipe().expect("pipe");
        let mut writer = std::fs::File::from(write_fd);
        writer.write_all(b"file:///tmp/a\n").expect("write payload");
        drop(writer);
        assert_eq!(
            read_all_fd(read_fd, 1024, Duration::from_secs(1)),
            Ok(b"file:///tmp/a\n".to_vec())
        );

        let (read_fd, write_fd) = create_pipe().expect("pipe");
        let mut writer = std::fs::File::from(write_fd);
        writer
            .write_all(&[b'x'; 9])
            .expect("write oversized payload");
        drop(writer);
        assert_eq!(
            read_all_fd(read_fd, 8, Duration::from_secs(1)),
            Err(FdReadError::TooLarge { limit: 8 }),
            "limit+1 bytes must fail instead of silently truncating"
        );

        let (read_fd, write_fd) = create_pipe().expect("pipe");
        let started = Instant::now();
        assert_eq!(
            read_all_fd(read_fd, 1024, Duration::from_millis(40)),
            Err(FdReadError::Timeout),
            "an open writer that never produces data must time out"
        );
        assert!(
            started.elapsed() >= Duration::from_millis(20),
            "timeout must respect the supplied deadline"
        );
        drop(write_fd);
    }

    #[test]
    fn drop_message_validates_uri_list_before_v3_finish() {
        let ready = drop_message_from_read(
            7,
            30.0,
            40.0,
            Ok(b"file:///tmp/one.txt\r\nfile:///tmp/two.txt\r\n".to_vec()),
        );
        match ready {
            DropWorkerMessage::Ready { token, paths, x, y } => {
                assert_eq!(token, 7);
                assert_eq!(
                    paths,
                    vec![PathBuf::from("/tmp/one.txt"), PathBuf::from("/tmp/two.txt")]
                );
                assert_eq!((x, y), (30.0, 40.0));
            }
            other => panic!("expected Ready, got {other:?}"),
        }

        let empty = drop_message_from_read(8, 0.0, 0.0, Ok(b"https://example.com\r\n".to_vec()));
        assert!(
            matches!(empty, DropWorkerMessage::Failed { token: 8, .. }),
            "non-file URIs must fail validation and never emit FileDrop"
        );

        let oversized =
            drop_message_from_read(9, 0.0, 0.0, Err(FdReadError::TooLarge { limit: 1024 }));
        assert!(matches!(
            oversized,
            DropWorkerMessage::Failed { token: 9, .. }
        ));
    }

    #[test]
    fn physical_dimensions_round_and_reject_oversized_surfaces() {
        assert_eq!(physical_dimensions(800, 600, 1.0), Ok((800, 600)));
        assert_eq!(physical_dimensions(800, 600, 1.25), Ok((1000, 750)));
        assert_eq!(physical_dimensions(0, 0, 1.0), Ok((1, 1)));
        assert_eq!(
            physical_dimensions(100, 50, f32::NAN),
            Ok((100, 50)),
            "非法缩放应回退到 1.0，而不是 panic 或产生 0 尺寸"
        );
        assert_eq!(physical_dimensions(16384, 1, 1.0), Ok((16384, 1)));
        let error = physical_dimensions(16385, 1, 1.0).expect_err("必须拒绝超限表面");
        assert!(error.contains("16385"), "{error}");
        assert!(error.contains("16384"), "{error}");
    }

    #[test]
    fn effective_scale_prefers_fractional_then_surface_outputs() {
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        let output_one = test_object_id(1);
        let output_two = test_object_id(2);
        let output_three = test_object_id(3);
        state.set_output_scale(output_one, 1);
        state.set_output_scale(output_two, 2);
        state.set_output_scale(output_three, 3);
        assert_eq!(
            state.effective_scale(),
            3.0,
            "未收到 surface enter 前才回退到已绑定输出的最大 scale"
        );

        state.enter_output(output_one);
        assert_eq!(
            state.effective_scale(),
            1.0,
            "surface 只位于 scale=1 输出时不得继承其他输出的全局最大值"
        );
        state.enter_output(output_two);
        assert_eq!(
            state.effective_scale(),
            2.0,
            "跨越多个输出时取 surface 所在输出的最大 scale"
        );
        state.set_output_scale(output_two, 4);
        assert_eq!(state.effective_scale(), 4.0);
        state.leave_output(output_two);
        assert_eq!(
            state.effective_scale(),
            1.0,
            "离开高缩放输出后必须立即回落到剩余 surface 输出"
        );
        state.enter_output(output_two);
        state.set_output_scale(output_two, 2);

        state.fractional_scale = Some(1.5);
        assert_eq!(state.effective_scale(), 1.5);

        state.fractional_scale = Some(0.5);
        assert_eq!(
            state.effective_scale(),
            2.0,
            "低于 1.0 的 fractional scale 不可信，应回退到 output scale"
        );

        state.surface_outputs.clear();
        assert_eq!(
            state.effective_scale(),
            3.0,
            "没有任何 surface 输出时回退到全局最大值"
        );
        state.output_scales.clear();
        state.fractional_scale = None;
        assert_eq!(state.effective_scale(), 1.0);
    }

    #[test]
    fn popup_surface_scale_prefers_own_fractional_outputs_then_main_fallback() {
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        let main = test_object_id(1);
        let popup = test_object_id(2);
        let other_popup = test_object_id(3);
        let output_one = test_object_id(10);
        let output_two = test_object_id(11);
        state.surface_id = Some(main);
        state.set_output_scale(output_one, 1);
        state.set_output_scale(output_two, 2);
        state.enter_output(output_one);
        state.fractional_scale = Some(1.5);

        assert_eq!(state.popup_surface_scale(main, 1.0), 1.5);
        assert_eq!(
            state.popup_surface_scale(popup, 1.5),
            1.5,
            "弹层尚未收到自身 scale 时回退到主窗口当前 scale，而非全局输出最大值"
        );

        state.enter_popup_output(popup, output_one);
        assert!(state.popup_event_seen);
        state.popup_event_seen = false;
        assert_eq!(state.popup_surface_scale(popup, 1.5), 1.0);

        state.enter_popup_output(popup, output_two);
        assert_eq!(state.popup_surface_scale(popup, 1.5), 2.0);

        assert!(
            state.apply_surface_fractional_scale(popup, 150),
            "150/120=1.25 是合法 preferred scale"
        );
        assert!(state.popup_event_seen);
        state.popup_event_seen = false;
        assert_eq!(state.popup_surface_scale(popup, 1.5), 1.25);
        assert_eq!(
            state.effective_scale(),
            1.5,
            "弹层 preferred scale 不得改写主表面有效 scale"
        );

        assert!(
            !state.apply_surface_fractional_scale(popup, 90),
            "低于 1.0 的 preferred scale 必须忽略"
        );
        assert!(!state.popup_event_seen);
        assert_eq!(
            state.popup_surface_scale(popup, 1.5),
            1.25,
            "非法值不得覆盖已记录的合法弹层 scale"
        );

        state.popup_fractional_scales.remove(&popup);
        assert_eq!(state.popup_surface_scale(popup, 1.5), 2.0);
        state.leave_popup_output(popup, output_two);
        assert!(state.popup_event_seen);
        state.popup_event_seen = false;
        assert_eq!(state.popup_surface_scale(popup, 1.5), 1.0);
        assert_eq!(state.popup_surface_scale(other_popup, 1.75), 1.75);
        assert_eq!(state.popup_surface_scale(other_popup, f32::NAN), 1.0);

        assert!(state.apply_surface_fractional_scale(main, 180));
        assert_eq!(state.fractional_scale, Some(1.5));
        assert_eq!(state.scale, 1.5);
        assert!(!state.apply_surface_fractional_scale(main, 60));
        assert_eq!(
            state.fractional_scale,
            Some(1.5),
            "主表面非法 preferred scale 不得清除既有值"
        );
        assert_eq!(state.scale, 1.5);
    }

    #[test]
    fn pointer_cursor_scale_follows_pointer_surface_and_popup_scale() {
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        let main = test_object_id(1);
        let popup = test_object_id(2);
        let output = test_object_id(10);
        state.surface_id = Some(main);
        state.set_output_scale(output, 2);
        state.enter_output(output);
        state.scale = 2.0;

        assert_eq!(
            state.pointer_cursor_scale(state.scale),
            2.0,
            "no pointer surface falls back to the main window scale"
        );
        state.pointer_surface = Some(main);
        assert_eq!(state.pointer_cursor_scale(state.scale), 2.0);

        state.enter_popup_output(popup, output);
        state.popup_fractional_scales.insert(popup, 1.5);
        state.pointer_surface = Some(popup);
        assert_eq!(
            state.pointer_cursor_scale(state.scale),
            1.5,
            "fallback cursor must follow the popup surface scale, not the main window scale"
        );

        state.pointer_surface = Some(test_object_id(99));
        assert_eq!(
            state.pointer_cursor_scale(state.scale),
            2.0,
            "untracked pointer surfaces fall back to the main window scale"
        );

        state.pointer_surface = None;
        assert_eq!(state.pointer_cursor_scale(f32::NAN), 1.0);
    }

    fn toplevel_state_bytes(values: &[u32]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_ne_bytes())
            .collect()
    }

    #[test]
    fn toplevel_states_decode_supported_bits_and_ignore_unknown_values() {
        assert_eq!(decode_toplevel_states(&[]), ToplevelStates::default());

        assert_eq!(
            decode_toplevel_states(&toplevel_state_bytes(&[1])),
            ToplevelStates {
                maximized: true,
                ..ToplevelStates::default()
            }
        );
        assert_eq!(
            decode_toplevel_states(&toplevel_state_bytes(&[2])),
            ToplevelStates {
                fullscreen: true,
                ..ToplevelStates::default()
            }
        );
        assert_eq!(
            decode_toplevel_states(&toplevel_state_bytes(&[4])),
            ToplevelStates {
                activated: true,
                ..ToplevelStates::default()
            }
        );
        assert_eq!(
            decode_toplevel_states(&toplevel_state_bytes(&[9])),
            ToplevelStates {
                suspended: true,
                ..ToplevelStates::default()
            }
        );

        let all = toplevel_state_bytes(&[1, 2, 4, 9, 3, 5, 7, 10, 13]);
        assert_eq!(
            decode_toplevel_states(&all),
            ToplevelStates {
                maximized: true,
                fullscreen: true,
                activated: true,
                suspended: true,
            }
        );
        assert_eq!(
            decode_toplevel_states(&[1, 0, 0]),
            ToplevelStates::default(),
            "不完整的状态数组应被忽略，而不是越界读取"
        );
    }

    #[test]
    fn toplevel_lifecycle_deduplicates_transitions_on_independent_axes() {
        let mut lifecycle = PlatformLifecycleState::new();
        assert_eq!(
            lifecycle.apply_configure(ToplevelStates {
                activated: true,
                ..ToplevelStates::default()
            }),
            [None, None],
            "初始基线与 AppHost 一致：激活且未挂起"
        );
        assert_eq!(
            lifecycle.apply_configure(ToplevelStates::default()),
            [Some(LifecycleEvent::Deactivated), None]
        );
        assert_eq!(
            lifecycle.apply_configure(ToplevelStates::default()),
            [None, None],
            "重复失活必须去重"
        );
        assert_eq!(
            lifecycle.apply_configure(ToplevelStates {
                suspended: true,
                ..ToplevelStates::default()
            }),
            [None, Some(LifecycleEvent::Suspended)],
            "失活不阻塞独立挂起轴"
        );
        assert_eq!(
            lifecycle.apply_configure(ToplevelStates {
                activated: true,
                suspended: true,
                ..ToplevelStates::default()
            }),
            [Some(LifecycleEvent::Activated), None]
        );
        assert_eq!(
            lifecycle.apply_configure(ToplevelStates {
                activated: true,
                ..ToplevelStates::default()
            }),
            [None, Some(LifecycleEvent::Resumed)]
        );
        assert_eq!(
            lifecycle.apply_configure(ToplevelStates {
                activated: false,
                suspended: true,
                ..ToplevelStates::default()
            }),
            [
                Some(LifecycleEvent::Deactivated),
                Some(LifecycleEvent::Suspended),
            ]
        );
        assert_eq!(
            lifecycle.apply_configure(ToplevelStates {
                activated: true,
                ..ToplevelStates::default()
            }),
            [
                Some(LifecycleEvent::Activated),
                Some(LifecycleEvent::Resumed)
            ],
            "同一 configure 内的双轴转换必须按固定顺序各上报一次"
        );
    }

    fn test_feedback_id(raw: u32) -> wayrs_client::core::ObjectId {
        wayrs_client::core::ObjectId(
            std::num::NonZeroU32::new(raw).expect("feedback object id 必须非零"),
        )
    }

    fn test_object_id(raw: u32) -> wayrs_client::core::ObjectId {
        wayrs_client::core::ObjectId(
            std::num::NonZeroU32::new(raw).expect("测试 Wayland object id 必须非零"),
        )
    }

    #[test]
    fn presentation_timestamp_combines_high_low_seconds_and_validates_nsec() {
        let seconds = (1u64 << 32) | 2;
        assert_eq!(
            presentation_timestamp_ns(1, 2, 3),
            Some(seconds * 1_000_000_000 + 3)
        );
        assert_eq!(presentation_timestamp_ns(0, 0, 0), Some(0));
        assert_eq!(
            presentation_timestamp_ns(0, 1, 1_000_000_000),
            None,
            "tv_nsec 达到 1 秒必须拒绝，而不是接受非法时间戳"
        );
        assert_eq!(
            presentation_timestamp_ns(u32::MAX, u32::MAX, 999_999_999),
            None,
            "溢出 u64 纳秒的时间戳必须返回 None"
        );
    }

    #[test]
    fn presentation_clock_now_reads_monotonic_clock_and_rejects_out_of_range_ids() {
        let now = presentation_clock_now_ns(libc::CLOCK_MONOTONIC as u32)
            .expect("CLOCK_MONOTONIC 必须可读");
        assert!(now > 0);
        assert_eq!(presentation_clock_now_ns(u32::MAX), None);
    }

    #[test]
    fn presentation_feedback_records_presented_and_discarded_stats() {
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        let presented_id = test_feedback_id(10);
        let discarded_id = test_feedback_id(11);
        state.presentation_pending.insert(presented_id, Some(1_000));
        state.presentation_pending.insert(discarded_id, Some(2_000));

        record_presentation_presented(
            &mut state,
            presented_id,
            wp_presentation_feedback::PresentedArgs {
                tv_sec_hi: 0,
                tv_sec_lo: 0,
                tv_nsec: 1_250,
                refresh: 16_666_667,
                seq_hi: 3,
                seq_lo: 7,
                flags: wp_presentation_feedback::Kind::Vsync
                    | wp_presentation_feedback::Kind::HwClock,
            },
        );
        assert_eq!(state.presentation_presented, 1);
        assert_eq!(state.presentation_discarded, 0);
        assert_eq!(state.presentation_last_latency_ns, Some(250));
        assert_eq!(state.presentation_last_refresh_ns, Some(16_666_667));
        assert_eq!(state.presentation_last_sequence, (3u64 << 32) | 7);
        assert_eq!(state.presentation_last_flags, 0x3);
        assert!(!state.presentation_pending.contains_key(&presented_id));

        record_presentation_discarded(&mut state, discarded_id);
        assert_eq!(state.presentation_discarded, 1);
        assert!(state.presentation_pending.is_empty());
    }

    #[test]
    fn presentation_feedback_without_submit_time_keeps_latency_unknown() {
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        let feedback_id = test_feedback_id(12);
        state.presentation_pending.insert(feedback_id, None);

        record_presentation_presented(
            &mut state,
            feedback_id,
            wp_presentation_feedback::PresentedArgs {
                tv_sec_hi: 0,
                tv_sec_lo: 0,
                tv_nsec: 1_000,
                refresh: 0,
                seq_hi: 0,
                seq_lo: 0,
                flags: wp_presentation_feedback::Kind::empty(),
            },
        );
        assert_eq!(state.presentation_presented, 1);
        assert_eq!(state.presentation_last_latency_ns, None);
        assert!(state.presentation_pending.is_empty());
    }

    #[test]
    fn presentation_feedback_rejects_timestamp_earlier_than_submit_time() {
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        let feedback_id = test_feedback_id(13);
        state.presentation_pending.insert(feedback_id, Some(2_000));

        record_presentation_presented(
            &mut state,
            feedback_id,
            wp_presentation_feedback::PresentedArgs {
                tv_sec_hi: 0,
                tv_sec_lo: 0,
                tv_nsec: 1_999,
                refresh: 16_666_667,
                seq_hi: 0,
                seq_lo: 0,
                flags: wp_presentation_feedback::Kind::empty(),
            },
        );
        assert_eq!(state.presentation_presented, 1);
        assert_eq!(state.presentation_last_latency_ns, None);
        assert_eq!(state.presentation_last_refresh_ns, Some(16_666_667));
        assert!(state.presentation_pending.is_empty());
    }

    #[test]
    fn ime_cancel_emits_one_empty_composition_and_advances_epoch() {
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        let before = state.ime_epoch;
        state.ime_composition_active = true;
        cancel_ime_composition(&mut state);
        assert_eq!(state.events.len(), 1);
        match &state.events[0] {
            RawEvent::ImePreedit { preedit, epoch } => {
                assert!(preedit.text().is_empty());
                assert!(!preedit.is_active());
                assert_eq!(*epoch, before + 1);
            }
            other => panic!("取消组合态必须发送空 ImePreedit，实际：{other:?}"),
        }
        cancel_ime_composition(&mut state);
        assert_eq!(state.events.len(), 1, "取消必须幂等，不能每帧重复排队");
    }

    #[test]
    fn ime_done_without_preedit_cancels_active_composition() {
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        let before = state.ime_epoch;
        state.ime_composition_active = true;

        apply_text_input_done(&mut state);

        assert!(!state.ime_composition_active);
        assert_eq!(state.ime_epoch, before + 1);
        assert_eq!(state.events.len(), 1);
        match &state.events[0] {
            RawEvent::ImePreedit { preedit, epoch } => {
                assert!(preedit.text().is_empty());
                assert!(!preedit.is_active());
                assert_eq!(*epoch, state.ime_epoch);
            }
            other => panic!("空 done 必须结束组合态，实际：{other:?}"),
        }

        apply_text_input_done(&mut state);
        assert_eq!(state.events.len(), 1, "已取消后空 done 不得重复发事件");
    }

    #[test]
    fn ime_done_with_preedit_emits_active_composition() {
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        state.pending_preedit = Some(PendingPreedit {
            text: "ni".to_string(),
            cursor_begin: 2,
            cursor_end: 2,
        });

        apply_text_input_done(&mut state);

        assert!(state.ime_composition_active);
        assert!(state.pending_preedit.is_none());
        assert_eq!(state.events.len(), 1);
        match &state.events[0] {
            RawEvent::ImePreedit { preedit, epoch } => {
                assert_eq!(preedit.text(), "ni");
                assert_eq!(preedit.cursor(), Some(2));
                assert!(preedit.is_active());
                assert_eq!(*epoch, state.ime_epoch);
            }
            other => panic!("预编辑必须原样送达，实际：{other:?}"),
        }
    }

    #[test]
    fn ime_done_with_empty_preedit_ends_composition() {
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        state.ime_composition_active = true;
        state.pending_preedit = Some(PendingPreedit {
            text: String::new(),
            cursor_begin: 0,
            cursor_end: 0,
        });

        apply_text_input_done(&mut state);

        assert!(!state.ime_composition_active);
        assert_eq!(state.events.len(), 1);
        match &state.events[0] {
            RawEvent::ImePreedit { preedit, .. } => {
                assert!(preedit.text().is_empty());
                assert!(!preedit.is_active());
            }
            other => panic!("空预编辑必须结束组合态，实际：{other:?}"),
        }
    }

    #[test]
    fn ime_done_cancel_and_commit_share_fresh_epoch() {
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        let before = state.ime_epoch;
        state.ime_composition_active = true;
        state.pending_commit = Some("你".to_string());

        apply_text_input_done(&mut state);

        assert!(!state.ime_composition_active);
        assert!(state.ime_commit_since_surrounding);
        assert_eq!(state.ime_epoch, before + 1);
        assert_eq!(state.events.len(), 2);
        match (&state.events[0], &state.events[1]) {
            (
                RawEvent::ImePreedit {
                    preedit: first,
                    epoch: first_epoch,
                },
                RawEvent::Ime {
                    text,
                    composition,
                    epoch: second_epoch,
                },
            ) => {
                assert!(first.text().is_empty());
                assert!(!first.is_active());
                assert_eq!(text, "你");
                assert!(!composition);
                assert_eq!(*first_epoch, before + 1);
                assert_eq!(*second_epoch, *first_epoch);
            }
            other => panic!("应先取消旧预编辑再提交，实际：{other:?}"),
        }
    }

    fn cached_surrounding(revision: u64, text: &str, cursor: usize) -> CachedWaylandSurrounding {
        let snapshot = TextStoreSnapshot::capture(
            TextStoreRevision::new(revision),
            text,
            0..text.len(),
            DocumentSelection::new(cursor, cursor),
            true,
            false,
            WAYLAND_TEXT_INPUT_CAPABILITIES,
        )
        .expect("测试快照必须合法");
        let payload = wayland_surrounding_payload(&snapshot).expect("surrounding 载荷必须合法");
        CachedWaylandSurrounding { payload, snapshot }
    }

    #[test]
    fn ime_done_applies_delete_commit_and_new_preedit_in_protocol_order() {
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        let before = state.ime_epoch;
        state.ime_composition_active = true;
        state.pending_preedit = Some(PendingPreedit {
            text: "ni".to_string(),
            cursor_begin: 2,
            cursor_end: 2,
        });
        state.last_surrounding = Some(cached_surrounding(7, "abcd", 2));
        capture_pending_delete(&mut state, 1, 1);
        state.pending_commit = Some("好".to_string());

        apply_text_input_done(&mut state);

        let fresh = before + 1;
        assert_eq!(state.ime_epoch, fresh);
        assert!(state.ime_composition_active);
        assert_eq!(state.events.len(), 4);
        match &state.events[0] {
            RawEvent::ImePreedit { preedit, epoch } => {
                assert!(preedit.text().is_empty());
                assert!(!preedit.is_active());
                assert_eq!(*epoch, fresh);
            }
            other => panic!("第一步必须清除旧预编辑，实际：{other:?}"),
        }
        match &state.events[1] {
            RawEvent::ImeDelete { request } => {
                assert_eq!(request.range(), 1..3);
                assert_eq!(request.revision(), TextStoreRevision::new(7));
                assert_eq!(request.epoch(), fresh);
            }
            other => panic!("第二步必须删除周围文本，实际：{other:?}"),
        }
        match &state.events[2] {
            RawEvent::Ime {
                text,
                composition,
                epoch,
            } => {
                assert_eq!(text, "好");
                assert!(!composition);
                assert_eq!(*epoch, fresh);
            }
            other => panic!("第三步必须提交文本，实际：{other:?}"),
        }
        match &state.events[3] {
            RawEvent::ImePreedit { preedit, epoch } => {
                assert_eq!(preedit.text(), "ni");
                assert!(preedit.is_active());
                assert_eq!(*epoch, fresh);
            }
            other => panic!("最后必须设置新预编辑，实际：{other:?}"),
        }
    }

    #[test]
    fn ime_delete_without_cached_or_capable_snapshot_fails_closed() {
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        capture_pending_delete(&mut state, 1, 0);
        apply_text_input_done(&mut state);
        assert!(state.events.is_empty());
        assert!(state.pending_delete.is_none());

        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        let snapshot = TextStoreSnapshot::capture(
            TextStoreRevision::new(3),
            "abcd",
            0..4,
            DocumentSelection::new(2, 2),
            true,
            false,
            TextStoreCapabilities::READ_ONLY_SURROUNDING,
        )
        .expect("只读 surrounding 快照");
        let payload = wayland_surrounding_payload(&snapshot).expect("只读载荷");
        state.last_surrounding = Some(CachedWaylandSurrounding { payload, snapshot });
        capture_pending_delete(&mut state, 1, 0);
        apply_text_input_done(&mut state);
        assert!(
            state.events.is_empty(),
            "未声明删除能力的快照不得生成写回请求"
        );
    }

    #[test]
    fn ime_delete_captures_context_at_callback_and_latest_request_wins() {
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        state.last_surrounding = Some(cached_surrounding(1, "abcd", 2));
        capture_pending_delete(&mut state, 1, 0);
        state.last_surrounding = Some(cached_surrounding(2, "abcd", 2));
        capture_pending_delete(&mut state, 0, 2);
        state.last_surrounding = Some(cached_surrounding(3, "abcd", 2));

        apply_text_input_done(&mut state);

        assert_eq!(state.events.len(), 1);
        match &state.events[0] {
            RawEvent::ImeDelete { request } => {
                assert_eq!(
                    request.revision(),
                    TextStoreRevision::new(2),
                    "必须使用后一条回调到达时捕获的快照"
                );
                assert_eq!(request.range(), 2..4, "同批删除由后一条覆盖前一条");
            }
            other => panic!("缺少失败闭合前的删除请求，实际：{other:?}"),
        }
    }

    #[test]
    fn ime_focus_change_discards_pending_delete() {
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        assert!(!observe_ime_focus_id(
            &mut state,
            Some("input.a".to_string())
        ));
        state.last_surrounding = Some(cached_surrounding(1, "abcd", 2));
        capture_pending_delete(&mut state, 1, 0);
        assert!(state.pending_delete.is_some());

        assert!(observe_ime_focus_id(
            &mut state,
            Some("input.b".to_string())
        ));
        assert!(state.pending_delete.is_none());
    }

    #[derive(Debug, PartialEq, Eq)]
    enum TextInputRequest {
        SetContentType(
            zwp_text_input_v3::ContentHint,
            zwp_text_input_v3::ContentPurpose,
        ),
        Enable,
        Disable,
        Commit,
    }

    #[derive(Default)]
    struct RecordingTextInputRequests {
        requests: Vec<TextInputRequest>,
    }

    impl RecordingTextInputRequests {
        fn take(&mut self) -> Vec<TextInputRequest> {
            std::mem::take(&mut self.requests)
        }

        fn commit(&mut self) {
            self.requests.push(TextInputRequest::Commit);
        }
    }

    impl TextInputContentRequests for RecordingTextInputRequests {
        fn set_content_type(
            &mut self,
            hint: zwp_text_input_v3::ContentHint,
            purpose: zwp_text_input_v3::ContentPurpose,
        ) {
            self.requests
                .push(TextInputRequest::SetContentType(hint, purpose));
        }

        fn enable(&mut self) {
            self.requests.push(TextInputRequest::Enable);
        }

        fn disable(&mut self) {
            self.requests.push(TextInputRequest::Disable);
        }
    }

    fn drive_text_input_content_type(
        state: &mut State,
        requests: &mut RecordingTextInputRequests,
        want_enabled: bool,
        role: Role,
        semantics: &Semantics,
    ) {
        let content_type = wayland_text_input_content_type(role, semantics);
        if sync_text_input_content_type(state, requests, want_enabled, content_type) {
            requests.commit();
        }
    }

    #[test]
    fn text_input_content_type_maps_only_explicit_roles_and_semantics() {
        use zwp_text_input_v3::{ContentHint, ContentPurpose};

        let normal = WaylandTextInputContentType {
            hint: ContentHint::None,
            purpose: ContentPurpose::Normal,
        };
        assert_eq!(
            wayland_text_input_content_type(Role::TEXT_INPUT, &Semantics::default()),
            normal
        );
        assert_eq!(
            wayland_text_input_content_type(Role::PANEL, &Semantics::default()),
            normal,
            "未知角色必须回落 Normal/None"
        );
        assert_eq!(
            wayland_text_input_content_type(Role::SEARCH_INPUT, &Semantics::default()),
            normal,
            "zwp_text_input_v3 没有 search purpose，禁止伪造未知枚举值"
        );
        assert_eq!(
            wayland_text_input_content_type(Role::NUMBER_INPUT, &Semantics::default()),
            WaylandTextInputContentType {
                hint: ContentHint::None,
                purpose: ContentPurpose::Number,
            }
        );

        let sensitive = Semantics::default()
            .sensitive(true)
            .prop("multiline", "true")
            .state("multiline", true);
        assert_eq!(
            wayland_text_input_content_type(Role::TEXT_INPUT, &sensitive),
            WaylandTextInputContentType {
                hint: ContentHint::SensitiveData,
                purpose: ContentPurpose::Password,
            },
            "敏感字段优先于多行语义，不能降格为普通多行输入"
        );

        let multiline_prop = Semantics::default().prop("multiline", "true");
        assert_eq!(
            wayland_text_input_content_type(Role::TEXT_INPUT, &multiline_prop),
            WaylandTextInputContentType {
                hint: ContentHint::Multiline,
                purpose: ContentPurpose::Normal,
            }
        );
        let multiline_state = Semantics::default().state("multiline", true);
        assert_eq!(
            wayland_text_input_content_type(Role::TEXT_INPUT, &multiline_state),
            WaylandTextInputContentType {
                hint: ContentHint::Multiline,
                purpose: ContentPurpose::Normal,
            }
        );
        let multiline_false = Semantics::default()
            .prop("multiline", "false")
            .state("multiline", false);
        assert_eq!(
            wayland_text_input_content_type(Role::TEXT_INPUT, &multiline_false),
            normal
        );
        assert_eq!(
            wayland_text_input_content_type(Role::PANEL, &multiline_state),
            normal,
            "未知角色不得凭任意语义猜测为多行"
        );
    }

    #[test]
    fn text_input_content_type_request_transcript_keeps_protocol_order() {
        use zwp_text_input_v3::{ContentHint, ContentPurpose};

        let mut state = test_state(None);
        let mut requests = RecordingTextInputRequests::default();
        let normal = Semantics::default();
        let password = Semantics::default().sensitive(true);
        let multiline = Semantics::default().prop("multiline", "true");

        drive_text_input_content_type(&mut state, &mut requests, true, Role::TEXT_INPUT, &normal);
        assert_eq!(
            requests.take(),
            vec![
                TextInputRequest::SetContentType(ContentHint::None, ContentPurpose::Normal),
                TextInputRequest::Enable,
                TextInputRequest::Commit,
            ],
            "首次启用必须在 enable 前发送 set_content_type"
        );
        assert!(state.text_input_enabled);
        assert_eq!(
            state.last_text_input_content_type,
            Some(WaylandTextInputContentType {
                hint: ContentHint::None,
                purpose: ContentPurpose::Normal,
            })
        );

        drive_text_input_content_type(&mut state, &mut requests, true, Role::SEARCH_INPUT, &normal);
        assert!(
            requests.take().is_empty(),
            "映射结果未变化时不得重复发送 set_content_type"
        );

        drive_text_input_content_type(&mut state, &mut requests, true, Role::TEXT_INPUT, &password);
        assert_eq!(
            requests.take(),
            vec![
                TextInputRequest::SetContentType(
                    ContentHint::SensitiveData,
                    ContentPurpose::Password,
                ),
                TextInputRequest::Commit,
            ],
            "已启用时焦点控件语义变化只重发 content type，不重发 enable"
        );

        drive_text_input_content_type(
            &mut state,
            &mut requests,
            true,
            Role::TEXT_INPUT,
            &multiline,
        );
        assert_eq!(
            requests.take(),
            vec![
                TextInputRequest::SetContentType(ContentHint::Multiline, ContentPurpose::Normal,),
                TextInputRequest::Commit,
            ]
        );

        drive_text_input_content_type(&mut state, &mut requests, true, Role::PANEL, &normal);
        assert_eq!(
            requests.take(),
            vec![
                TextInputRequest::SetContentType(ContentHint::None, ContentPurpose::Normal),
                TextInputRequest::Commit,
            ],
            "焦点切到未知角色时回落普通文本"
        );

        drive_text_input_content_type(&mut state, &mut requests, false, Role::TEXT_INPUT, &normal);
        assert_eq!(
            requests.take(),
            vec![TextInputRequest::Disable, TextInputRequest::Commit]
        );
        assert!(!state.text_input_enabled);
        assert_eq!(state.last_text_input_content_type, None);

        drive_text_input_content_type(&mut state, &mut requests, true, Role::TEXT_INPUT, &normal);
        assert_eq!(
            requests.take(),
            vec![
                TextInputRequest::SetContentType(ContentHint::None, ContentPurpose::Normal),
                TextInputRequest::Enable,
                TextInputRequest::Commit,
            ],
            "disable/re-enable 后即使组合相同也必须先重发 set_content_type 再 enable"
        );
    }

    #[test]
    fn pointer_capability_loss_releases_held_buttons_once() {
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        state.last_pointer = Some((42.0, 24.0));
        set_mouse_button_pressed(&mut state, MouseButton::Left, true);
        set_mouse_button_pressed(&mut state, MouseButton::Left, true);
        set_mouse_button_pressed(&mut state, MouseButton::Right, true);
        assert_eq!(
            state.pressed_mouse_buttons,
            vec![MouseButton::Left, MouseButton::Right]
        );

        release_pressed_mouse_buttons(&mut state);
        assert!(state.pressed_mouse_buttons.is_empty());
        assert_eq!(state.events.len(), 2);
        match &state.events[0] {
            RawEvent::MouseUp { x, y, button, mods } => {
                assert_eq!((*x, *y), (42.0, 24.0));
                assert_eq!(*button, MouseButton::Left);
                assert_eq!(*mods, Modifiers::default());
            }
            other => panic!("缺少按下按钮的 MouseUp，实际：{other:?}"),
        }
        match &state.events[1] {
            RawEvent::MouseUp { button, .. } => assert_eq!(*button, MouseButton::Right),
            other => panic!("缺少第二个 MouseUp，实际：{other:?}"),
        }

        release_pressed_mouse_buttons(&mut state);
        assert_eq!(state.events.len(), 2, "释放后不得重复发 MouseUp");

        set_mouse_button_pressed(&mut state, MouseButton::Middle, true);
        set_mouse_button_pressed(&mut state, MouseButton::Middle, false);
        assert!(state.pressed_mouse_buttons.is_empty());
    }

    #[test]
    fn pointer_capability_loss_without_last_position_uses_origin() {
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        set_mouse_button_pressed(&mut state, MouseButton::Left, true);

        release_pressed_mouse_buttons(&mut state);

        assert_eq!(state.events.len(), 1);
        match &state.events[0] {
            RawEvent::MouseUp { x, y, .. } => assert_eq!((*x, *y), (0.0, 0.0)),
            other => panic!("缺少兜底坐标的 MouseUp，实际：{other:?}"),
        }
    }

    #[test]
    fn ime_preedit_preserves_cursor_and_selection() {
        let collapsed = preedit_composition("ni".to_string(), 1, 1);
        assert_eq!(collapsed.text(), "ni");
        assert_eq!(collapsed.cursor(), Some(1));
        assert_eq!(collapsed.selection(), None);

        let selected = preedit_composition("ni".to_string(), 0, 2);
        assert_eq!(selected.text(), "ni");
        assert_eq!(selected.cursor(), Some(2));
        assert_eq!(selected.selection(), Some((0, 2)));

        let hidden = preedit_composition("ni".to_string(), -1, -1);
        assert_eq!(hidden.text(), "ni");
        assert_eq!(hidden.cursor(), None);
        assert_eq!(hidden.selection(), None);

        let clamped = preedit_composition("ni".to_string(), 999, 999);
        assert_eq!(clamped.cursor(), Some(2));
        assert_eq!(clamped.selection(), None);

        let empty = preedit_composition(String::new(), 0, 0);
        assert!(!empty.is_active());
        assert_eq!(empty.cursor(), None);
        assert_eq!(empty.selection(), None);
    }

    #[test]
    fn ime_focus_change_advances_epoch_and_discards_pending_composition() {
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        assert!(!observe_ime_focus_id(
            &mut state,
            Some("input.a".to_string())
        ));
        let baseline = state.ime_epoch;
        state.pending_preedit = Some(PendingPreedit {
            text: "ni".to_string(),
            cursor_begin: 2,
            cursor_end: 2,
        });
        state.pending_commit = Some("你".to_string());
        state.ime_composition_active = true;

        assert!(observe_ime_focus_id(
            &mut state,
            Some("input.b".to_string())
        ));
        assert!(state.ime_epoch > baseline);
        assert!(state.pending_preedit.is_none());
        assert!(state.pending_commit.is_none());
        assert!(!state.ime_composition_active);
        assert_eq!(state.events.len(), 1);
        match &state.events[0] {
            RawEvent::ImePreedit { preedit, epoch } => {
                assert!(!preedit.is_active());
                assert_eq!(*epoch, state.ime_epoch);
            }
            other => panic!("焦点变化必须清空旧组合态，实际：{other:?}"),
        }

        assert!(!observe_ime_focus_id(
            &mut state,
            Some("input.b".to_string())
        ));
        assert!(observe_ime_focus_id(&mut state, None));
    }

    #[test]
    fn toplevel_state_reports_maximized_only_for_maximized_bit() {
        assert_eq!(toplevel_window_state(false), WindowState::Normal);
        assert_eq!(toplevel_window_state(true), WindowState::Maximized);
    }

    #[test]
    fn window_state_plan_is_idempotent_and_requests_only_needed_transitions() {
        assert!(plan_window_state(WindowState::Normal, false, false).is_noop());
        assert_eq!(
            plan_window_state(WindowState::Normal, true, true),
            WindowStatePlan {
                unset_fullscreen: true,
                unset_maximized: true,
                set_maximized: false,
                set_minimized: false,
            }
        );
        assert_eq!(
            plan_window_state(WindowState::Maximized, false, false),
            WindowStatePlan {
                unset_fullscreen: false,
                unset_maximized: false,
                set_maximized: true,
                set_minimized: false,
            }
        );
        assert!(plan_window_state(WindowState::Maximized, true, false).is_noop());
        assert_eq!(
            plan_window_state(WindowState::Maximized, true, true),
            WindowStatePlan {
                unset_fullscreen: true,
                unset_maximized: false,
                set_maximized: false,
                set_minimized: false,
            }
        );
        assert_eq!(
            plan_window_state(WindowState::Minimized, true, true),
            WindowStatePlan {
                unset_fullscreen: false,
                unset_maximized: false,
                set_maximized: false,
                set_minimized: true,
            }
        );
    }

    #[test]
    fn drag_accepts_only_uri_list_mime_types() {
        let uri = preferred_uri_mime(&["text/uri-list;charset=utf-8".to_string()])
            .expect("charset 变体必须被接受");
        assert_eq!(uri.as_bytes(), b"text/uri-list;charset=utf-8");
        assert!(preferred_uri_mime(&["text/plain;charset=utf-8".to_string()]).is_none());
        assert!(preferred_uri_mime(&["image/png".to_string()]).is_none());
    }

    #[test]
    fn keyboard_translates_non_us_layout_with_modifiers() {
        let keymap = XkbKeymap::parse(KEYMAP_TEST_DE).expect("测试 keymap 应解析成功");
        let mut state = test_state(Some(keymap));
        let none = Modifiers::default();
        let shift = Modifiers {
            shift: true,
            ..none
        };

        assert_click_char(&mut state, 16, 'q', none);
        state.keyboard_mods = ModifierState::new(SHIFT, 0, 0, 0);
        assert_click_char(&mut state, 16, 'Q', shift);
        state.keyboard_mods = ModifierState::new(LEVEL3, 0, 0, 0);
        assert_click_char(&mut state, 16, '@', none);
        assert_click_char(&mut state, 18, '€', none);
        state.keyboard_mods = ModifierState::new(SHIFT | LEVEL3, 0, 0, 0);
        assert_click_char(&mut state, 16, 'Ω', shift);
        state.keyboard_mods = ModifierState::new(0, 0, LOCK, 0);
        assert_click_char(&mut state, 16, 'Q', none);
        assert_click_char(&mut state, 18, 'E', none);
        state.keyboard_mods = ModifierState::new(LEVEL3, 0, LOCK, 0);
        assert_click_char(&mut state, 16, '@', none);
        assert_click_char(&mut state, 18, '€', none);
        state.keyboard_mods = ModifierState::new(SHIFT, 0, LOCK, 0);
        assert_click_char(&mut state, 16, 'q', shift);
    }

    #[test]
    fn keyboard_dead_key_compose_commits_and_swallows_releases() {
        let keymap = XkbKeymap::parse(KEYMAP_TEST_DE).expect("测试 keymap 应解析成功");
        let mut state = test_state(Some(keymap));
        state.compose = ComposeState::from_test_source(r#"<dead_acute> <e> : "e\u0301""#);
        let now = Instant::now();

        handle_key_press(&mut state, 13, now);
        assert!(state.events.is_empty(), "dead key 不能产生 KeyDown");
        assert!(state.compose.is_composing());
        assert!(state.repeat.is_none(), "dead key 不能进入自动重复");
        assert!(state.compose_pressed.contains(&13));

        handle_key_press(&mut state, 13, now + Duration::from_millis(500));
        assert!(
            state.events.is_empty(),
            "重复按下 dead key 不能重复提交或取消"
        );
        assert!(state.compose.is_composing());

        handle_key_release(&mut state, 13);
        assert!(state.events.is_empty(), "dead key 的 KeyUp 必须被吞掉");
        assert!(state.compose.is_composing(), "释放前缀不能取消序列");
        assert!(!state.compose_pressed.contains(&13));

        handle_key_press(&mut state, 42, now);
        handle_key_release(&mut state, 42);
        assert!(state.events.is_empty(), "修饰键不能生成 KeyDown/KeyUp");
        assert!(state.compose.is_composing(), "修饰键不能取消 Compose");

        handle_key_press(&mut state, 18, now);
        assert_eq!(
            state.events,
            vec![RawEvent::Char { c: 'e' }, RawEvent::Char { c: '\u{0301}' },],
            "多 scalar Compose 结果按顺序逐字符提交，不能产生 KeyDown"
        );
        assert!(state.compose_pressed.contains(&18));
        assert!(!state.compose.is_composing());

        state.events.clear();
        handle_key_release(&mut state, 18);
        assert!(state.events.is_empty(), "Compose 目标键的 KeyUp 必须被吞掉");
        assert!(state.pressed_keys.is_empty());
        assert!(state.compose_pressed.is_empty());
    }

    #[test]
    fn keyboard_compose_cancel_swallows_cancel_key() {
        let keymap = XkbKeymap::parse(KEYMAP_TEST_DE).expect("测试 keymap 应解析成功");
        let mut state = test_state(Some(keymap));
        state.compose = ComposeState::from_test_source(r#"<dead_acute> <e> : "é""#);
        let now = Instant::now();

        handle_key_press(&mut state, 13, now);
        handle_key_release(&mut state, 13);
        assert!(state.compose.is_composing());

        handle_key_press(&mut state, 1, now);
        assert!(state.events.is_empty(), "取消序列的 Esc 不能泄漏为 KeyDown");
        assert!(state.compose_pressed.contains(&1));
        assert!(!state.compose.is_composing());
        handle_key_release(&mut state, 1);
        assert!(state.events.is_empty(), "取消键的 KeyUp 也必须被吞掉");
    }

    #[test]
    fn keyboard_uses_us_fallback_only_when_keymap_is_absent() {
        let now = Instant::now();

        let mut fallback = test_state(None);
        click_key(&mut fallback, 30, now);
        assert_eq!(
            fallback.events,
            vec![
                RawEvent::KeyDown {
                    key: Key::Char('a'),
                    mods: Modifiers::default(),
                    repeat: false,
                },
                RawEvent::KeyUp {
                    key: Key::Char('a'),
                    mods: Modifiers::default(),
                },
            ]
        );

        let keymap = XkbKeymap::parse(KEYMAP_TEST_DE).expect("测试 keymap 应解析成功");
        let mut mapped = test_state(Some(keymap));
        click_key(&mut mapped, 30, now);
        assert!(
            mapped.events.is_empty(),
            "有效 keymap 下未映射键必须返回空，不得偷偷回退 US"
        );
    }

    #[test]
    fn keyboard_repeat_re_resolves_layout_and_stops_for_dead_keys() {
        let keymap = XkbKeymap::parse(KEYMAP_TEST_DE).expect("测试 keymap 应解析成功");
        let mut state = test_state(Some(keymap));
        let now = Instant::now();
        state.repeat_rate_hz = 25;
        state.repeat_delay_ms = 0;

        handle_key_press(&mut state, 16, now);
        assert!(state.repeat.is_some());
        state.events.clear();
        state.keyboard_mods = ModifierState::new(SHIFT | LEVEL3, 0, 0, 0);

        let mut repeat_events = Vec::new();
        emit_repeat(&mut state, now, &mut repeat_events);
        assert_eq!(
            repeat_events,
            vec![RawEvent::KeyDown {
                key: Key::Char('Ω'),
                mods: Modifiers {
                    shift: true,
                    ..Modifiers::default()
                },
                repeat: true,
            }],
            "重复事件必须按当前修饰键重新解析布局"
        );

        handle_key_release(&mut state, 16);
        state.events.clear();
        state.repeat = Some(RepeatState {
            keycode: 13,
            next_at: now,
            rate_hz: 25,
        });
        let mut dead_repeat = Vec::new();
        emit_repeat(&mut state, now, &mut dead_repeat);
        assert!(dead_repeat.is_empty(), "dead key 不能被重复提交");
        assert!(state.repeat.is_none());
    }

    #[test]
    fn keyboard_key_up_keeps_the_translation_from_key_down() {
        let keymap = XkbKeymap::parse(KEYMAP_TEST_DE).expect("测试 keymap 应解析成功");
        let mut state = test_state(Some(keymap));
        let now = Instant::now();
        state.keyboard_mods = ModifierState::new(LEVEL3, 0, 0, 0);

        handle_key_press(&mut state, 18, now);
        assert_eq!(
            state.events,
            vec![RawEvent::KeyDown {
                key: Key::Char('€'),
                mods: Modifiers::default(),
                repeat: false,
            }]
        );

        state.events.clear();
        state.keyboard_mods = ModifierState::default();
        handle_key_release(&mut state, 18);
        assert_eq!(
            state.events,
            vec![RawEvent::KeyUp {
                key: Key::Char('€'),
                mods: Modifiers::default(),
            }],
            "修饰键先于主键释放时，KeyUp 必须沿用 KeyDown 的翻译"
        );
        assert!(state.pressed_keys.is_empty());
    }

    #[test]
    fn read_keymap_requires_exact_bounded_bytes() {
        struct TempDir(PathBuf);

        impl TempDir {
            fn new(label: &str) -> Self {
                let path = std::env::temp_dir()
                    .join(format!("y901-wayland-{label}-{}", std::process::id()));
                let _ = std::fs::remove_dir_all(&path);
                std::fs::create_dir_all(&path).expect("创建临时 keymap 目录");
                Self(path)
            }
        }

        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        fn keymap_fd(dir: &TempDir, name: &str, bytes: &[u8]) -> OwnedFd {
            let path = dir.0.join(name);
            let mut file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(true)
                .open(path)
                .expect("创建临时 keymap 文件");
            file.write_all(bytes).expect("写入测试 keymap");
            file.seek(SeekFrom::End(0))
                .expect("把共享文件偏移移动到末尾");
            file.into()
        }

        let dir = TempDir::new("keymap-read-test");
        let bytes = b"xkb_keymap {};\0".to_vec();
        let fd = keymap_fd(&dir, "valid", &bytes);
        let read = read_keymap(fd, bytes.len()).expect("应读取完整 keymap");
        assert_eq!(read, bytes);
        assert_eq!(
            keymap::decode_keymap_bytes(read),
            Ok("xkb_keymap {};".to_string())
        );

        let fd = keymap_fd(&dir, "truncated", b"abc");
        let error = read_keymap(fd, 5).expect_err("短于 size 的 keymap 必须拒绝");
        assert!(error.contains("截断"), "{error}");

        let fd = keymap_fd(&dir, "empty", b"");
        assert!(read_keymap(fd, 0)
            .expect_err("size 为 0 必须拒绝")
            .contains('0'));

        let fd = keymap_fd(&dir, "oversize", b"");
        let error =
            read_keymap(fd, keymap::MAX_KEYMAP_BYTES + 1).expect_err("超过上限的 keymap 必须拒绝");
        assert!(error.contains("上限"), "{error}");
    }

    /// 真实 compositor 冒烟测试：建窗、首帧上屏、收到 frame callback。
    ///
    /// 默认忽略；由 `scripts/wayland-smoke.sh` 在 Weston 下显式运行。
    #[test]
    #[ignore = "需要真实 Wayland compositor；用 scripts/wayland-smoke.sh 运行"]
    fn wayland_smoke_presents_first_frame_and_acknowledges_callback() {
        let options = Options::new("Y901 Wayland smoke", 320, 200);
        let mut window = WaylandWindow::create(&options).expect("创建 Wayland 窗口失败");
        let caps = window.capabilities();
        assert!(caps.configure_acks >= 1, "没有收到初始 configure：{caps:?}");
        assert!(caps.compositor_version >= 1);
        assert!(caps.xdg_wm_base_version >= 1);

        let mut tree = UiTree::new(Box::new(Flex::column("root")));
        let (width, height) = window.viewport();
        tree.layout(Size::new(width as f32, height as f32), window.soft_mut());
        tree.invalidate_all();

        let outcome = window.render(&mut tree).expect("首帧渲染失败");
        assert_eq!(
            outcome,
            RenderOutcome::Presented,
            "首帧应真正提交，而不是被跳过或无限重试"
        );

        let caps = window.capabilities();
        assert!(
            caps.presentation,
            "Weston headless 冒烟要求 compositor 提供 wp_presentation：{:?}",
            caps
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            let caps = window.capabilities();
            if caps.frames_acknowledged > 0 && caps.presentation_presented > 0 {
                break;
            }
            let events = window.wait_events(50).unwrap_or_default();
            assert!(
                !window.take_forced_close(),
                "等待 frame callback 时窗口被强制关闭：{:?}",
                events
            );
        }
        let caps = window.capabilities();
        assert!(
            caps.frames_acknowledged >= 1,
            "3 秒内未收到 frame callback：{caps:?}"
        );
        assert!(
            caps.presentation_clock_id.is_some(),
            "启用 wp_presentation 后必须收到 clock_id：{caps:?}"
        );
        assert!(
            caps.presentation_presented >= 1,
            "3 秒内未收到 wp_presentation_feedback.presented：{caps:?}"
        );
        assert_eq!(
            caps.presentation_discarded, 0,
            "首帧不应被 compositor 丢弃：{caps:?}"
        );
        assert!(
            caps.presentation_last_refresh_ns.is_some(),
            "presented 后必须记录刷新周期（即使为 0）：{caps:?}"
        );
        assert!(
            caps.presentation_last_latency_ns.is_some(),
            "clock_id 与首帧提交时间齐备时必须计算出呈现延迟：{caps:?}"
        );
        assert!(
            window.state.presentation_pending.is_empty(),
            "presented 后必须清理对应 feedback 待定项"
        );
    }

    /// 真实 compositor 冒烟：原生 `xdg_popup` 建面、configure/ack、
    /// 独立 buffer 上屏、UI 关闭与 `popup_done` dismissal。
    #[test]
    #[ignore = "需要真实 Wayland compositor；用 scripts/wayland-smoke.sh 运行"]
    fn wayland_smoke_maps_native_xdg_popup_and_acknowledges_configure() {
        let options = Options::new("Y901 Wayland popup smoke", 320, 200).native_popups(true);
        let mut window = WaylandWindow::create(&options).expect("创建 Wayland 窗口失败");
        assert!(
            window.capabilities().xdg_wm_base_version >= 1,
            "原生弹层需要 xdg_wm_base：{:?}",
            window.capabilities()
        );

        let mut tree = UiTree::new(Box::new(CursorGrid::new("root")));
        tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
        let (width, height) = window.viewport();
        tree.layout(Size::new(width as f32, height as f32), window.soft_mut());
        tree.invalidate_all();
        assert_eq!(
            window.render(&mut tree).expect("主窗口首帧渲染失败"),
            RenderOutcome::Presented
        );
        assert!(window.main_mapped, "主窗口必须先映射再创建 xdg_popup");

        let anchor = Rect::new(200.0, 180.0, 80.0, 20.0);
        assert!(tree.open_popup(
            Box::new(FixedPopup::new("popup", Size::new(120.0, 120.0))),
            anchor,
        ));
        tree.layout(Size::new(width as f32, height as f32), window.soft_mut());
        tree.invalidate_all();
        let stack = tree.native_popup_stack().expect("必须发布原生弹层栈");
        assert_eq!(stack.layers.len(), 1);
        assert_eq!(stack.layers[0].id, "popup");
        assert!(stack.layers[0].native, "越界锚点必须选择原生表面");
        assert_eq!(stack.layers[0].z_index, 0);
        assert_eq!(stack.layers[0].rect, Rect::new(200.0, 200.0, 120.0, 120.0));
        assert_eq!(stack.layers[0].anchor, anchor);

        let _ = window.render(&mut tree).expect("创建原生弹层失败");
        wait_for_native_popups_presented(&mut window, &mut tree, 0, 1);
        let caps = window.capabilities();
        assert_eq!(caps.native_popups_created, 1);
        assert_eq!(caps.native_popups_active, 1);
        assert_eq!(caps.popup_configure_acks, 1);
        assert_eq!(caps.popup_frames_presented, 1);
        assert_eq!(caps.native_popup_fallbacks, 0);

        {
            let entry = window.popup_entries.first().expect("原生弹层 entry");
            assert_eq!(entry.id, "popup");
            assert_eq!(entry.rect, Rect::new(200.0, 200.0, 120.0, 120.0));
            assert_eq!(entry.anchor, anchor);
            assert_eq!(entry.logical_width, 120);
            assert_eq!(entry.logical_height, 120);
            let (expected_physical_w, expected_physical_h) =
                physical_dimensions(120, 120, window.scale).expect("合法物理尺寸");
            assert_eq!(entry.physical_width, expected_physical_w);
            assert_eq!(entry.physical_height, expected_physical_h);
            assert_eq!(
                entry.parent_logical,
                (window.logical_width, window.logical_height)
            );
            assert!(entry.configured);
            assert!(entry.presented_once);
            assert!(!entry.needs_repaint);
            let origin = window
                .state
                .popup_surface_origins
                .get(&entry.surface.id())
                .copied()
                .expect("弹层必须登记输入原点");
            assert_eq!(
                origin.x, entry.rect.x,
                "输入原点必须锚定树内自然矩形，不随 compositor 约束调整漂移"
            );
            assert_eq!(origin.y, entry.rect.y);
            assert_eq!(origin.scale, window.scale);
        }

        assert!(tree.close_popup("popup"));
        tree.invalidate_all();
        assert_eq!(
            window.render(&mut tree).expect("关闭原生弹层失败"),
            RenderOutcome::Presented
        );
        assert!(window.popup_entries.is_empty());
        assert_eq!(window.capabilities().native_popups_active, 0);
        assert_eq!(window.capabilities().popup_configure_acks, 1);
        assert_eq!(window.capabilities().popup_frames_presented, 1);

        assert!(tree.open_popup(
            Box::new(FixedPopup::new("popup", Size::new(120.0, 120.0))),
            anchor,
        ));
        tree.layout(Size::new(width as f32, height as f32), window.soft_mut());
        tree.invalidate_all();
        let _ = window.render(&mut tree).expect("重新创建原生弹层失败");
        wait_for_native_popups_presented(&mut window, &mut tree, 1, 1);
        assert_eq!(window.capabilities().native_popups_created, 2);
        let token = window
            .popup_entries
            .first()
            .expect("重新创建的原生弹层 entry")
            .token;
        window.state.popup_done.insert(token);
        window.state.popup_event_seen = true;
        assert_eq!(
            window.render(&mut tree).expect("处理 popup_done 失败"),
            RenderOutcome::Presented
        );
        assert!(tree.popups().is_empty(), "popup_done 必须关闭树内浮层");
        assert!(window.popup_entries.is_empty());
        assert_eq!(window.capabilities().native_popups_active, 0);
        assert_eq!(window.capabilities().native_popup_dismissals, 1);

        let invalid_anchor = Rect::new(400.0, 100.0, 20.0, 10.0);
        assert!(tree.open_popup(
            Box::new(FixedPopup::new("popup", Size::new(120.0, 120.0))),
            invalid_anchor,
        ));
        tree.layout(Size::new(width as f32, height as f32), window.soft_mut());
        tree.invalidate_all();
        let stack = tree.native_popup_stack().expect("越界锚点应进入原生栈");
        assert_eq!(stack.layers.len(), 1);
        assert!(stack.layers[0].native);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let outcome = window.render(&mut tree).expect("非法锚点回退失败");
            assert!(
                !window.take_forced_close(),
                "等待回退时窗口被强制关闭：{:?}",
                window.capabilities()
            );
            if tree.popup_hosting() == PopupHosting::InWindow {
                assert_eq!(
                    outcome,
                    RenderOutcome::RetryScheduled {
                        after: Duration::from_millis(4),
                    },
                    "回退后必须立即请求下一帧绘制窗口内 Overlay"
                );
                break;
            }
            assert_eq!(
                outcome,
                RenderOutcome::RetryScheduled {
                    after: Duration::from_millis(4),
                },
                "尚未回退时应是主窗口缓冲暂忙重试"
            );
            let _ = window.wait_events(20);
            assert!(
                Instant::now() < deadline,
                "5 秒内未触发原生弹层失败闭合回退：{:?}",
                window.capabilities()
            );
        }
        assert_eq!(tree.popup_hosting(), PopupHosting::InWindow);
        assert!(window.popup_entries.is_empty());
        assert_eq!(window.capabilities().native_popup_fallbacks, 1);

        tree.layout(Size::new(width as f32, height as f32), window.soft_mut());
        tree.invalidate_all();
        render_until_presented(&mut window, &mut tree);
        assert_eq!(tree.popups().len(), 1);
        assert_eq!(tree.popups()[0].rect(), Rect::new(200.0, 0.0, 120.0, 120.0));
        assert!(!tree.popups()[0].is_native());
        assert!(tree.close_popup("popup"));
        tree.invalidate_all();
        render_until_presented(&mut window, &mut tree);
    }

    /// 真实 compositor 冒烟：多原生弹层按开启顺序叠加；关闭顶层时复用底层表面
    /// 与 token，随后关闭剩余层并清理全部协议对象。
    #[test]
    #[ignore = "需要真实 Wayland compositor；用 scripts/wayland-smoke.sh 运行"]
    fn wayland_smoke_keeps_lower_native_xdg_popup_when_top_closes() {
        let options = Options::new("Y901 Wayland popup stack smoke", 320, 200).native_popups(true);
        let mut window = WaylandWindow::create(&options).expect("创建 Wayland 窗口失败");
        assert!(
            window.capabilities().xdg_wm_base_version >= 1,
            "原生弹层需要 xdg_wm_base：{:?}",
            window.capabilities()
        );

        let mut tree = UiTree::new(Box::new(CursorGrid::new("root")));
        tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
        let (width, height) = window.viewport();
        tree.layout(Size::new(width as f32, height as f32), window.soft_mut());
        tree.invalidate_all();
        assert_eq!(
            window.render(&mut tree).expect("主窗口首帧渲染失败"),
            RenderOutcome::Presented
        );

        let anchor_a = Rect::new(200.0, 180.0, 80.0, 20.0);
        assert!(tree.open_popup(
            Box::new(FixedPopup::new("popup-a", Size::new(120.0, 100.0))),
            anchor_a,
        ));
        tree.layout(Size::new(width as f32, height as f32), window.soft_mut());
        tree.invalidate_all();
        let stack = tree.native_popup_stack().expect("首个弹层应进入原生栈");
        assert_eq!(stack.layers.len(), 1);
        assert_eq!(stack.layers[0].id, "popup-a");
        assert!(stack.layers[0].native);
        assert_eq!(stack.layers[0].rect, Rect::new(200.0, 200.0, 120.0, 100.0));
        let _ = window.render(&mut tree).expect("创建底层原生弹层失败");
        wait_for_native_popups_presented(&mut window, &mut tree, 0, 1);
        let frames_after_a = window.capabilities().popup_frames_presented;
        assert_eq!(window.capabilities().native_popups_created, 1);
        assert_eq!(window.popup_entries.len(), 1);
        let token_a = window.popup_entries[0].token;

        let anchor_b = Rect::new(20.0, 180.0, 80.0, 20.0);
        assert!(tree.open_popup(
            Box::new(FixedPopup::new("popup-b", Size::new(90.0, 70.0))),
            anchor_b,
        ));
        tree.layout(Size::new(width as f32, height as f32), window.soft_mut());
        tree.invalidate_all();
        let stack = tree.native_popup_stack().expect("双弹层应进入原生栈");
        assert_eq!(
            stack
                .layers
                .iter()
                .map(|layer| layer.id.as_str())
                .collect::<Vec<_>>(),
            vec!["popup-a", "popup-b"]
        );
        assert_eq!(
            stack
                .layers
                .iter()
                .map(|layer| layer.z_index)
                .collect::<Vec<_>>(),
            vec![0, 1]
        );
        assert!(stack.layers.iter().all(|layer| layer.native));
        assert_eq!(stack.layers[0].rect, Rect::new(200.0, 200.0, 120.0, 100.0));
        assert_eq!(stack.layers[1].rect, Rect::new(20.0, 200.0, 90.0, 70.0));

        let _ = window.render(&mut tree).expect("创建顶层原生弹层失败");
        wait_for_native_popups_presented(&mut window, &mut tree, frames_after_a, 2);
        let caps = window.capabilities();
        assert_eq!(caps.native_popups_created, 2);
        assert_eq!(caps.native_popups_active, 2);
        assert_eq!(caps.popup_configure_acks, 2);
        assert_eq!(window.popup_entries.len(), 2);
        assert_eq!(window.popup_entries[0].id, "popup-a");
        assert_eq!(window.popup_entries[0].token, token_a);
        assert_eq!(window.popup_entries[1].id, "popup-b");
        let token_b = window.popup_entries[1].token;
        assert_ne!(token_a, token_b);
        for entry in &window.popup_entries {
            let origin = window
                .state
                .popup_surface_origins
                .get(&entry.surface.id())
                .copied()
                .expect("每个弹层都必须登记输入原点");
            assert_eq!(origin.x, entry.rect.x);
            assert_eq!(origin.y, entry.rect.y);
            assert_eq!(origin.scale, window.scale);
        }

        assert!(tree.close_popup("popup-b"));
        tree.invalidate_all();
        render_until_presented(&mut window, &mut tree);
        assert_eq!(window.popup_entries.len(), 1);
        assert_eq!(window.popup_entries[0].id, "popup-a");
        assert_eq!(
            window.popup_entries[0].token, token_a,
            "关闭顶层必须保留底层表面与 token，不得重建前缀"
        );
        assert_eq!(window.capabilities().native_popups_created, 2);
        assert_eq!(window.capabilities().native_popups_active, 1);

        assert!(tree.close_popup("popup-a"));
        tree.invalidate_all();
        render_until_presented(&mut window, &mut tree);
        assert!(window.popup_entries.is_empty());
        assert_eq!(window.capabilities().native_popups_active, 0);
        assert_eq!(window.capabilities().native_popups_created, 2);
    }

    /// 真实 compositor 冒烟：锚点位于父弹层内的上层表面必须成为嵌套
    /// `xdg_popup`，在父层映射后才创建，并按顶层优先顺序销毁与重建。
    #[test]
    #[ignore = "需要真实 Wayland compositor；用 scripts/wayland-smoke.sh 运行"]
    fn wayland_smoke_nests_native_xdg_popup_under_mapped_parent() {
        let options = Options::new("Y901 Wayland nested popup smoke", 320, 200).native_popups(true);
        let mut window = WaylandWindow::create(&options).expect("创建 Wayland 窗口失败");
        assert!(
            window.capabilities().xdg_wm_base_version >= 1,
            "原生弹层需要 xdg_wm_base：{:?}",
            window.capabilities()
        );

        let mut tree = UiTree::new(Box::new(CursorGrid::new("root")));
        tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
        let (width, height) = window.viewport();
        tree.layout(Size::new(width as f32, height as f32), window.soft_mut());
        tree.invalidate_all();
        assert_eq!(
            window.render(&mut tree).expect("主窗口首帧渲染失败"),
            RenderOutcome::Presented
        );

        let parent_anchor = Rect::new(120.0, 100.0, 80.0, 20.0);
        assert!(tree.open_popup(
            Box::new(FixedPopup::new("menu", Size::new(140.0, 120.0))),
            parent_anchor,
        ));
        tree.layout(Size::new(width as f32, height as f32), window.soft_mut());
        tree.invalidate_all();
        let _ = window.render(&mut tree).expect("创建父原生弹层失败");
        wait_for_native_popups_presented(&mut window, &mut tree, 0, 1);
        assert_eq!(window.popup_entries.len(), 1);
        let parent = &window.popup_entries[0];
        let parent_surface = parent.surface.id();
        let parent_xdg_surface = parent.xdg_surface.id();
        let parent_token = parent.token;
        let parent_logical = (parent.logical_width, parent.logical_height);
        assert_eq!(
            parent.parent_surface,
            window.objects.xdg_surface.id(),
            "首层原生弹层必须挂在主 xdg_surface"
        );
        let parent_rect = tree.popup_rect("menu").expect("父弹层矩形");
        let child_anchor = Rect::new(parent_rect.x + 16.0, parent_rect.y + 16.0, 80.0, 20.0);

        assert!(tree.open_popup(
            Box::new(FixedPopup::new("submenu", Size::new(100.0, 80.0))),
            child_anchor,
        ));
        tree.layout(Size::new(width as f32, height as f32), window.soft_mut());
        tree.invalidate_all();
        let stack = tree.native_popup_stack().expect("嵌套双弹层栈");
        assert_eq!(
            stack
                .layers
                .iter()
                .map(|layer| layer.id.as_str())
                .collect::<Vec<_>>(),
            vec!["menu", "submenu"]
        );
        assert!(stack.layers.iter().all(|layer| layer.native));

        let frames_before_child = window.capabilities().popup_frames_presented;
        let _ = window.render(&mut tree).expect("创建嵌套原生弹层失败");
        wait_for_native_popups_presented(&mut window, &mut tree, frames_before_child, 2);
        assert_eq!(window.popup_entries.len(), 2);
        assert_eq!(window.popup_entries[0].token, parent_token);
        let child = &window.popup_entries[1];
        assert_eq!(child.id, "submenu");
        assert_eq!(
            child.parent_surface, parent_xdg_surface,
            "嵌套弹层必须挂在父 xdg_popup 的 xdg_surface"
        );
        assert_eq!(
            child.parent_logical, parent_logical,
            "嵌套 positioner 的 parent_size 必须取父弹层逻辑尺寸"
        );
        assert_eq!(
            window
                .state
                .popup_surface_origins
                .get(&child.surface.id())
                .copied()
                .expect("嵌套弹层输入原点")
                .x,
            child.rect.x,
            "嵌套弹层输入坐标仍投影到主窗口树内绝对矩形"
        );
        assert_eq!(
            window
                .state
                .popup_surface_origins
                .get(&child.surface.id())
                .copied()
                .expect("嵌套弹层输入原点")
                .y,
            child.rect.y
        );
        let child_token = child.token;
        assert_ne!(child_token, parent_token);

        assert!(tree.close_popup("submenu"));
        tree.invalidate_all();
        render_until_presented(&mut window, &mut tree);
        assert_eq!(window.popup_entries.len(), 1);
        assert_eq!(window.popup_entries[0].token, parent_token);
        assert_eq!(window.popup_entries[0].surface.id(), parent_surface);
        assert_eq!(window.capabilities().native_popups_active, 1);

        assert!(tree.open_popup(
            Box::new(FixedPopup::new("submenu", Size::new(100.0, 80.0))),
            child_anchor,
        ));
        tree.layout(Size::new(width as f32, height as f32), window.soft_mut());
        tree.invalidate_all();
        let frames_before_reopen = window.capabilities().popup_frames_presented;
        let _ = window.render(&mut tree).expect("重建嵌套原生弹层失败");
        wait_for_native_popups_presented(&mut window, &mut tree, frames_before_reopen, 2);
        assert_eq!(window.popup_entries.len(), 2);
        assert_eq!(
            window.popup_entries[0].token, parent_token,
            "关闭子层不得重建仍存活的父层"
        );
        assert_eq!(window.popup_entries[1].parent_surface, parent_xdg_surface);

        assert!(tree.close_popup("submenu"));
        assert!(tree.close_popup("menu"));
        tree.invalidate_all();
        render_until_presented(&mut window, &mut tree);
        assert!(window.popup_entries.is_empty());
        assert_eq!(window.capabilities().native_popups_active, 0);
        assert_eq!(window.capabilities().native_popups_created, 3);
    }

    /// 真实 compositor 冒烟：主窗口用户输入 serial 驱动首层 grab，父弹层仍
    /// grabbing 时由键盘输入 serial 驱动嵌套子弹层 grab；销毁顶层后父层 surface
    /// 与 grab 记录保持不动。Weston 9 只安装键盘 grab 而不重发 enter，因此断言
    /// 以实际键盘 serial 与 grab 记录为准，不要求焦点表面切换。
    #[test]
    #[ignore = "需要带 wl_seat 的 compositor 与 xdotool；用 scripts/wayland-smoke.sh 运行"]
    fn wayland_smoke_forwards_popup_grabs_through_nested_chain() {
        let options = Options::new("Y901 Wayland nested grab smoke", 800, 600)
            .fullscreen(true)
            .native_popups(true);
        let mut window = WaylandWindow::create(&options).expect("创建 Wayland 窗口失败");
        let mut tree = UiTree::new(Box::new(CursorGrid::new("root")));
        tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
        let (width, height) = window.viewport();
        tree.layout(Size::new(width as f32, height as f32), window.soft_mut());
        tree.invalidate_all();
        assert_eq!(
            window.render(&mut tree).expect("全屏首帧渲染失败"),
            RenderOutcome::Presented
        );
        wait_for_frame_ack(&mut window);

        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline {
            let caps = window.capabilities();
            if caps.seat && caps.pointer && caps.keyboard {
                break;
            }
            let _ = window.wait_events(50);
        }
        assert!(
            window.capabilities().pointer && window.capabilities().keyboard,
            "嵌套 grab 冒烟需要 pointer 与 keyboard：{:?}",
            window.capabilities()
        );
        let main_surface = window
            .state
            .surface_id
            .expect("主窗口必须已登记 wl_surface");
        let (window_id, _, _) = weston_x11_window();
        xdotool(&["windowfocus", "--sync", &window_id]);
        xdotool(&["mousemove", "--sync", "--window", &window_id, "400", "300"]);
        xdotool(&["click", "1"]);
        let parent_grab_serial = wait_for_grab_serial(&mut window, "父弹层");
        assert_eq!(
            window.state.pointer_surface,
            Some(main_surface),
            "首次点击必须落在主表面上"
        );

        let parent_anchor = Rect::new(400.0, 540.0, 120.0, 30.0);
        assert!(tree.open_popup(
            Box::new(FixedPopup::focusable("menu", Size::new(220.0, 160.0))),
            parent_anchor,
        ));
        tree.layout(Size::new(width as f32, height as f32), window.soft_mut());
        tree.invalidate_all();
        let _ = window.render(&mut tree).expect("创建并 grab 父弹层失败");
        wait_for_native_popups_presented(&mut window, &mut tree, 0, 1);
        assert_eq!(window.popup_entries.len(), 1);
        let parent_token = window.popup_entries[0].token;
        let parent_surface = window.popup_entries[0].surface.id();
        let parent_xdg_surface = window.popup_entries[0].xdg_surface.id();
        assert_eq!(
            window
                .state
                .popup_tokens
                .get(&parent_token)
                .and_then(|record| record.grab_serial),
            Some(parent_grab_serial),
            "父层 grab serial 必须来自主表面真实点击"
        );

        let focus_deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < focus_deadline && !window.state.keyboard_focus {
            let _ = window.wait_events(20);
        }
        assert!(
            window.state.keyboard_focus && window.state.keyboard_surface.is_some(),
            "嵌套 grab 前必须存在可用键盘焦点：caps={:?}",
            window.capabilities()
        );

        xdotool(&["windowfocus", "--sync", &window_id]);
        xdotool(&["keydown", "57"]);
        let child_grab_serial = wait_for_grab_serial(&mut window, "嵌套子弹层");
        assert_ne!(child_grab_serial, parent_grab_serial);
        let parent_rect = tree.popup_rect("menu").expect("父弹层矩形");
        let child_anchor = Rect::new(parent_rect.x + 24.0, parent_rect.y + 24.0, 100.0, 24.0);
        assert!(tree.open_popup(
            Box::new(FixedPopup::focusable("submenu", Size::new(160.0, 100.0),)),
            child_anchor,
        ));
        tree.layout(Size::new(width as f32, height as f32), window.soft_mut());
        tree.invalidate_all();
        let frames_before_child = window.capabilities().popup_frames_presented;
        let _ = window
            .render(&mut tree)
            .expect("创建并 grab 嵌套子弹层失败");
        xdotool(&["keyup", "57"]);
        wait_for_native_popups_presented(&mut window, &mut tree, frames_before_child, 2);
        assert_eq!(window.popup_entries.len(), 2);
        let child = &window.popup_entries[1];
        let child_token = child.token;
        assert_eq!(child.id, "submenu");
        assert_eq!(child.parent_surface, parent_xdg_surface);
        assert_eq!(
            window
                .state
                .popup_tokens
                .get(&child_token)
                .and_then(|record| record.grab_serial),
            Some(child_grab_serial),
            "子弹层 grab 必须消费父层 grabbed 之后的新用户输入 serial"
        );
        assert_eq!(
            window
                .state
                .popup_tokens
                .get(&parent_token)
                .and_then(|record| record.grab_serial),
            Some(parent_grab_serial),
            "嵌套 grab 不得清除父层 grab 记录"
        );

        assert!(tree.close_popup("submenu"));
        tree.invalidate_all();
        render_until_presented(&mut window, &mut tree);
        assert_eq!(window.popup_entries.len(), 1);
        assert_eq!(window.popup_entries[0].token, parent_token);
        assert_eq!(window.popup_entries[0].surface.id(), parent_surface);
        assert_eq!(
            window
                .state
                .popup_tokens
                .get(&parent_token)
                .and_then(|record| record.grab_serial),
            Some(parent_grab_serial),
            "销毁顶层后父层 grab 记录必须保留"
        );

        assert!(tree.close_popup("menu"));
        tree.invalidate_all();
        render_until_presented(&mut window, &mut tree);
        assert!(window.popup_entries.is_empty());
        assert!(!window.state.has_grabbing_popup());
    }

    /// 需要 compositor 提供 `wl_seat`；Weston headless 后端没有 seat，
    /// 应在 Xvfb + Weston X11 后端下运行。
    #[test]
    #[ignore = "需要带 wl_seat 的 compositor；用 scripts/wayland-smoke.sh 运行"]
    fn wayland_smoke_exposes_pointer_and_keyboard_when_seat_present() {
        let options = Options::new("Y901 Wayland seat smoke", 320, 200);
        let mut window = WaylandWindow::create(&options).expect("创建 Wayland 窗口失败");

        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            let caps = window.capabilities();
            if caps.seat && caps.pointer && caps.keyboard {
                break;
            }
            let _ = window.wait_events(50);
        }
        let caps = window.capabilities();
        assert!(caps.seat, "compositor 未暴露 wl_seat：{caps:?}");
        assert!(
            caps.pointer && caps.keyboard,
            "wl_seat 未同时提供 pointer 与 keyboard 能力：{caps:?}"
        );
    }

    /// 两个独立 Wayland 连接之间的真实剪贴板往返：
    /// 窗口 A 获得焦点并写入 selection，窗口 B 获得焦点的同时读取 A 的 source。
    #[test]
    #[ignore = "需要带 wl_seat 的 compositor；用 scripts/wayland-smoke.sh 运行"]
    fn wayland_smoke_clipboard_roundtrips_between_focused_windows() {
        let text = "Y901 Wayland 剪贴板跨窗口文本\n第二行";

        let options_a = Options::new("Y901 Wayland clipboard A", 320, 200);
        let mut window_a = WaylandWindow::create(&options_a).expect("创建窗口 A 失败");
        present_first_frame(&mut window_a, "clipboard-a");

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let _ = window_a.wait_events(50);
            if window_a.state.keyboard_focus && clipboard_bridge(&window_a).test_has_serial() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "窗口 A 未在 3 秒内获得键盘焦点与输入 serial：{:?}",
                window_a.capabilities()
            );
        }

        crate::clipboard_set_text(text).expect("窗口 A 写入 selection 失败");
        let deadline = Instant::now() + Duration::from_secs(3);
        while window_a.state.clipboard_sources.is_empty() && Instant::now() < deadline {
            let _ = window_a.wait_events(20);
        }
        assert!(
            !window_a.state.clipboard_sources.is_empty(),
            "窗口 A 没有创建 wl_data_source"
        );
        assert_eq!(
            crate::clipboard_get_text(),
            Ok(text.to_string()),
            "窗口 A 本地缓存应立即可读"
        );

        let options_b = Options::new("Y901 Wayland clipboard B", 320, 200);
        let mut window_b = WaylandWindow::create(&options_b).expect("创建窗口 B 失败");
        present_first_frame(&mut window_b, "clipboard-b");

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let _ = window_a.wait_events(10);
            let _ = window_b.wait_events(10);
            if !window_a.state.keyboard_focus
                && window_b.state.keyboard_focus
                && window_b.state.selection_offer.is_some()
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "窗口 B 未在 3 秒内获得焦点与 selection offer：A={:?} B={:?}",
                window_a.capabilities(),
                window_b.capabilities()
            );
        }
        assert!(
            window_b
                .state
                .selection_mimes
                .iter()
                .any(|mime| mime.eq_ignore_ascii_case("text/plain;charset=utf-8")),
            "窗口 B 未看到 UTF-8 文本 MIME：{:?}",
            window_b.state.selection_mimes
        );

        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(crate::clipboard_get_text());
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut result = None;
        while Instant::now() < deadline && result.is_none() {
            let _ = window_a.wait_events(10);
            let _ = window_b.wait_events(10);
            match rx.try_recv() {
                Ok(value) => result = Some(value),
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    panic!("剪贴板读取线程意外退出");
                }
            }
        }
        let got = result
            .expect("3 秒内没有完成跨连接剪贴板读取")
            .expect("窗口 B 读取窗口 A 的 selection 失败");
        assert_eq!(got, text, "跨连接剪贴板内容必须逐字节一致");
        assert!(
            window_b.state.clipboard_sources.is_empty(),
            "窗口 B 不应通过本地写入缓存伪造读取结果"
        );
        assert_eq!(
            clipboard_bridge(&window_b)
                .test_remote_ready_text()
                .as_deref(),
            Some(text),
            "窗口 B 的远端 selection 缓存应来自 wl_data_offer.receive"
        );

        let replacement = "窗口 B 接管 selection";
        crate::clipboard_set_text(replacement).expect("窗口 B 写入 selection 失败");
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let _ = window_a.wait_events(10);
            let _ = window_b.wait_events(10);
            if !window_b.state.clipboard_sources.is_empty()
                && window_a.state.clipboard_sources.is_empty()
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "窗口 B 接管后未在 3 秒内完成 source 创建与 A 的 cancelled 清理：\
                 A_sources={} B_sources={}",
                window_a.state.clipboard_sources.len(),
                window_b.state.clipboard_sources.len()
            );
        }
        assert_eq!(
            crate::clipboard_get_text(),
            Ok(replacement.to_string()),
            "焦点仍在窗口 B，应读取其本地新 selection"
        );
    }

    /// 真实 compositor 冒烟：全屏窗口按区域切换六种内置光标，
    /// 通过 xdotool 注入 X11 指针位置并确认 `wl_pointer.set_cursor` 生效。
    #[test]
    #[ignore = "需要带 wl_seat 的 compositor 与 xdotool；用 scripts/wayland-smoke.sh 运行"]
    fn wayland_smoke_applies_pointer_cursor_shapes() {
        let options = Options::new("Y901 Wayland cursor smoke", 800, 600).fullscreen(true);
        let mut window = WaylandWindow::create(&options).expect("创建 Wayland 窗口失败");
        assert!(
            window.capabilities().pointer,
            "compositor 未暴露 wl_pointer：{:?}",
            window.capabilities()
        );
        window.cursor_theme = CursorTheme::with_config(Vec::new(), "default", 24);
        window.state.cursor_applied = None;
        window.state.cursor_error_shape = None;

        let mut tree = UiTree::new(Box::new(CursorGrid::new("cursor-grid")));
        let (width, height) = window.viewport();
        tree.layout(Size::new(width as f32, height as f32), window.soft_mut());
        tree.invalidate_all();
        assert_eq!(
            window.render(&mut tree).expect("全屏首帧渲染失败"),
            RenderOutcome::Presented
        );
        wait_for_frame_ack(&mut window);

        let (window_id, x11_width, x11_height) = weston_x11_window();
        assert!(
            x11_width >= 300 && x11_height >= 200,
            "Weston X11 窗口过小：{x11_width}x{x11_height}"
        );
        let columns = [x11_width / 6, x11_width / 2, x11_width - x11_width / 6];
        let rows = [x11_height / 4, x11_height - x11_height / 4];
        let cases = [
            (columns[0], rows[0], Cursor::Default),
            (columns[1], rows[0], Cursor::Pointer),
            (columns[2], rows[0], Cursor::Text),
            (columns[0], rows[1], Cursor::ResizeHorizontal),
            (columns[1], rows[1], Cursor::ResizeVertical),
            (columns[2], rows[1], Cursor::Grab),
        ];
        for (x, y, expected) in cases {
            let x = x.to_string();
            let y = y.to_string();
            xdotool(&["mousemove", "--sync", "--window", &window_id, &x, &y]);
            wait_for_cursor_shape(&mut window, &mut tree, expected);
        }
        let surfaces = window
            .cursor_surfaces
            .iter()
            .filter(|slot| slot.is_some())
            .count();
        if window.capabilities().cursor_shape_protocol {
            assert_eq!(surfaces, 0, "compositor 枚举光标路径不应创建客户端光标表面");
        } else {
            assert_eq!(surfaces, 6, "回退路径应缓存六种客户端光标表面");
        }
    }

    /// 真实 compositor 冒烟：German QWERTZ、AltGr、Dead key/Compose 与 CapsLock。
    ///
    /// 由 `scripts/wayland-smoke.sh` 以 `XKB_DEFAULT_LAYOUT=de` 启动 Weston，
    /// 再通过 xdotool 向 Weston 的 X11 后端注入物理键。
    #[test]
    #[ignore = "需要带 wl_seat 的 compositor 与 xdotool；用 scripts/wayland-smoke.sh 运行"]
    fn wayland_smoke_translates_non_us_keymap_and_dead_keys() {
        let options = Options::new("Y901 Wayland keymap smoke", 800, 600).fullscreen(true);
        let mut window = WaylandWindow::create(&options).expect("创建 Wayland 窗口失败");
        present_first_frame(&mut window, "keymap-de");
        wait_for_frame_ack(&mut window);

        let (window_id, width, height) = weston_x11_window();
        let center_x = (width / 2).to_string();
        let center_y = (height / 2).to_string();
        xdotool(&["windowfocus", "--sync", &window_id]);
        xdotool(&[
            "mousemove",
            "--sync",
            "--window",
            &window_id,
            &center_x,
            &center_y,
        ]);
        xdotool(&["click", "1"]);
        wait_for_german_keyboard_focus(&mut window);
        let _ = settle_key_events(&mut window, Duration::from_millis(120));
        assert!(
            window.state.pressed_keys.is_empty(),
            "聚焦后不应遗留按下的键：{:?}",
            window.state.pressed_keys
        );

        // 通过 X11 keycode 注入物理按键位置；宿主 X server 同样是 German 布局，
        // 因此不能用 "z"/"y" 这类 keysym 名称，否则会先经过宿主布局再映射一次。
        xdotool(&["key", "52"]);
        assert_eq!(
            collect_key_events(&mut window, 2, Duration::from_secs(3)),
            vec![
                RawEvent::KeyDown {
                    key: Key::Char('y'),
                    mods: Modifiers::default(),
                    repeat: false,
                },
                RawEvent::KeyUp {
                    key: Key::Char('y'),
                    mods: Modifiers::default(),
                },
            ],
            "German QWERTZ 的物理 Z 键应输出 y"
        );

        xdotool(&["key", "29"]);
        assert_eq!(
            collect_key_events(&mut window, 2, Duration::from_secs(3)),
            vec![
                RawEvent::KeyDown {
                    key: Key::Char('z'),
                    mods: Modifiers::default(),
                    repeat: false,
                },
                RawEvent::KeyUp {
                    key: Key::Char('z'),
                    mods: Modifiers::default(),
                },
            ],
            "German QWERTZ 的物理 Y 键应输出 z"
        );

        xdotool(&["key", "108+26"]);
        assert_eq!(
            collect_key_events(&mut window, 2, Duration::from_secs(3)),
            vec![
                RawEvent::KeyDown {
                    key: Key::Char('€'),
                    mods: Modifiers::default(),
                    repeat: false,
                },
                RawEvent::KeyUp {
                    key: Key::Char('€'),
                    mods: Modifiers::default(),
                },
            ],
            "AltGr+E 应输出 EuroSign"
        );

        xdotool(&["key", "21"]);
        let dead_key_events = settle_key_events(&mut window, Duration::from_millis(200));
        assert!(
            dead_key_events.is_empty(),
            "dead_acute 本身不能产生 KeyDown/KeyUp/Char：{dead_key_events:?}"
        );
        assert!(
            window.state.compose.is_composing(),
            "dead_acute 应进入 Compose 状态"
        );

        xdotool(&["key", "26"]);
        let composed = collect_key_events(&mut window, 1, Duration::from_secs(3));
        assert_eq!(
            composed,
            vec![RawEvent::Char { c: 'é' }],
            "dead_acute + e 只能提交一个组合字符，且不泄漏 KeyDown/KeyUp"
        );
        assert!(!window.state.compose.is_composing());
        assert!(window.state.pressed_keys.is_empty());
        assert!(window.state.compose_pressed.is_empty());

        xdotool(&["key", "66"]);
        let _ = settle_key_events(&mut window, Duration::from_millis(150));
        xdotool(&["key", "108+24"]);
        assert_eq!(
            collect_key_events(&mut window, 2, Duration::from_secs(3)),
            vec![
                RawEvent::KeyDown {
                    key: Key::Char('@'),
                    mods: Modifiers::default(),
                    repeat: false,
                },
                RawEvent::KeyUp {
                    key: Key::Char('@'),
                    mods: Modifiers::default(),
                },
            ],
            "CapsLock+AltGr+Q 在 German 布局下应输出 @"
        );

        xdotool(&["key", "50+108+24"]);
        assert_eq!(
            collect_key_events(&mut window, 2, Duration::from_secs(3)),
            vec![
                RawEvent::KeyDown {
                    key: Key::Char('Ω'),
                    mods: Modifiers {
                        shift: true,
                        ..Modifiers::default()
                    },
                    repeat: false,
                },
                RawEvent::KeyUp {
                    key: Key::Char('Ω'),
                    mods: Modifiers::default(),
                },
            ],
            "Shift+CapsLock+AltGr+Q 在 German 布局下应输出 Ω"
        );

        xdotool(&["key", "66"]);
        let _ = settle_key_events(&mut window, Duration::from_millis(150));
        xdotool(&["key", "24"]);
        assert_eq!(
            collect_key_events(&mut window, 2, Duration::from_secs(3)),
            vec![
                RawEvent::KeyDown {
                    key: Key::Char('q'),
                    mods: Modifiers::default(),
                    repeat: false,
                },
                RawEvent::KeyUp {
                    key: Key::Char('q'),
                    mods: Modifiers::default(),
                },
            ],
            "关闭 CapsLock 后 German Q 键应恢复小写"
        );
    }
}
