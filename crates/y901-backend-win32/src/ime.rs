//! 极简 Win32 IME 绑定。
//!
//! 只做终端需要的事：拿组合串、拿提交串、把候选窗钉在光标处。
//! `windows-sys` 不覆盖 imm32，这里手写函数声明。

use std::ffi::c_void;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use y901_ui::{CompositionAttribute, CompositionAttributeRange, CompositionClauseRange};

mod tsf;
mod tsf_display;
mod tsf_metadata;
mod tsf_state;

pub(crate) use tsf::{
    caret_screen_rect as tsf_caret_screen_rect, deactivate_owner as tsf_deactivate_owner,
    deactivate_source as tsf_deactivate_source, destroy_owner as tsf_destroy_owner,
    destroy_source as tsf_destroy_source, prepare_focus_change as tsf_prepare_focus_change,
    screen_rect_for_window as tsf_screen_rect_for_window, source_is_owned as tsf_source_is_owned,
    sync_document as tsf_sync_document, take_pending_selection as tsf_take_pending_selection,
    TsfSyncRequest as TsfSync,
};

/// 开始组字（输入法开始拼一个候选串）。
pub const WM_IME_STARTCOMPOSITION: u32 = 0x010D;
/// 结束组字。
pub const WM_IME_ENDCOMPOSITION: u32 = 0x010E;
/// 组字更新；`lParam` 的 `GCS_*` 位标出本次携带了什么。
pub const WM_IME_COMPOSITION: u32 = 0x010F;

/// 本次携带的是"正在组字的中间串"（预编辑文本）。
pub const GCS_COMPSTR: u32 = 0x0008;
/// 本次/本次可查询的逐字符组合属性（每项为该位置一个属性码）。
pub const GCS_COMPATTR: u32 = 0x0010;
/// 本次/本次可查询的组合子句边界（UTF-16 code unit 偏移数组）。
pub const GCS_COMPCLAUSE: u32 = 0x0020;
/// 本次/本次可查询的组合串光标位置（UTF-16 code unit）。
pub const GCS_CURSORPOS: u32 = 0x0080;
/// 本次携带的是"已确定的最终串"，应当作为 `UiEvent::Text` 提交。
pub const GCS_RESULTSTR: u32 = 0x0800;

/// `CompositionForm.style`：`current_position` 是**客户区坐标**。
///
/// `ImmSetCompositionWindow` 要求客户区坐标 —— 这是唯一一个不要求屏幕坐标的 API。
const CFS_POINT: u32 = 0x0002;
/// `CandidateForm.style`：`current_position` 是**屏幕坐标**（MSDN: CFS_CANDIDATEPOS）。
///
/// **不要用 `CFS_POINT`（0x0002）**：它在 `CandidateForm` 里不是合法位，
/// 结果是候选窗根本不动（输入法候选框永远停在屏幕左上角/默认位置）。
const CFS_CANDIDATEPOS: u32 = 0x0008;

/// `ImmNotifyIME` 动作：取消当前组合串。
const NI_COMPOSITIONSTR: u32 = 0x0015;
/// `NI_COMPOSITIONSTR` 的子动作：丢弃尚未提交的组字。
const CPS_CANCEL: u32 = 0x0004;
/// `ImmNotifyIME` 动作：关闭候选列表。
const NI_CLOSECANDIDATE: u32 = 0x0011;

#[link(name = "imm32")]
unsafe extern "system" {
    fn ImmGetContext(hwnd: HWND) -> *mut c_void;
    fn ImmReleaseContext(hwnd: HWND, himc: *mut c_void) -> i32;
    fn ImmGetCompositionStringW(himc: *mut c_void, index: u32, buf: *mut c_void, len: u32) -> i32;
    fn ImmSetCompositionWindow(himc: *mut c_void, form: *const CompositionForm) -> i32;
    fn ImmSetCandidateWindow(himc: *mut c_void, form: *const CandidateForm) -> i32;
    fn ImmNotifyIME(himc: *mut c_void, action: u32, index: u32, value: u32) -> i32;
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CompositionForm {
    style: u32,
    current_position: POINT,
    area: [i32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CandidateForm {
    index: u32,
    style: u32,
    current_position: POINT,
    area: [i32; 4],
}

/// 组合态：正在拼写的拼音（绝不进 Grid）。
#[derive(Default)]
pub struct ImeState {
    /// UTF-16 组合串。
    pub composing: Vec<u16>,
    /// `GCS_COMPATTR` 原始字节（每个字素/码元位置一项）。
    attributes: Vec<u8>,
    /// `GCS_COMPCLAUSE` 原始 UTF-16 子句边界。
    clauses: Vec<u32>,
    /// 组合串内光标位置（UTF-16 code unit）；`None` 表示平台未提供。
    cursor_utf16: Option<usize>,
    /// 是否处于组合中。
    pub active: bool,
    /// 光标位置（客户区像素），用于画覆盖层。
    /// 留作后续接线：候选窗定位需要它，当前由组件自绘。
    // 诊断 API：预编辑光标位置，供覆盖层绘制
    // 归类：诊断 API —— `caret` 只被 `Y901_IME_DUMP` 读，供 IME 定位排查
    #[allow(dead_code)]
    pub caret: (f32, f32),
    /// 当前允许驱动这份组字状态的窗口 HWND。
    ///
    /// 主窗口与原生弹层共用 owner 的 IME 事实源；必须记录来源，否则旧弹层
    /// 迟到的 `WM_IME_ENDCOMPOSITION` 会清掉新焦点正在组的内容。
    source: Option<isize>,
    /// 焦点来源的单调世代。每次重绑/清空都推进，供迟到消息校验。
    epoch: u64,
}

impl ImeState {
    /// 当前预编辑串。为什么与"已提交文本"分开：预编辑只画在覆盖层，绝不进网格——否则撤销一次组字就要回滚整屏。
    pub fn composing_text(&self) -> String {
        String::from_utf16_lossy(&self.composing)
    }

    /// 组合串内光标的 UTF-8 字节偏移。
    ///
    /// IMM 的 `GCS_CURSORPOS` 以 UTF-16 code unit 计数；框架事件全程使用
    /// UTF-8 字节偏移。落在代理对内部的异常位置会吸附到该字符之前，越界值
    /// 钳制到串尾，保证 `Composition` 不会拿到非法切片点。
    pub fn composing_cursor_utf8(&self) -> Option<usize> {
        self.cursor_utf16
            .map(|position| utf16_boundary_to_utf8(&self.composing, position))
    }

    /// 组合串内规范化的属性区间（UTF-8 字节偏移）。
    pub fn composing_attributes_utf8(&self) -> Vec<CompositionAttributeRange> {
        composition_attributes_utf8(&self.composing, &self.attributes)
    }

    /// 组合串内规范化的子句区间（UTF-8 字节偏移）。
    pub fn composing_clauses_utf8(&self) -> Vec<CompositionClauseRange> {
        composition_clauses_utf8(&self.composing, &self.clauses)
    }

    /// 清空预编辑状态（组字被取消、或焦点离开输入框时调用）。
    pub fn clear(&mut self) {
        self.composing.clear();
        self.attributes.clear();
        self.clauses.clear();
        self.cursor_utf16 = None;
        self.active = false;
    }

    /// 同一个 IME 来源内发生控件焦点切换。
    ///
    /// 保留 HWND 事实源，但推进世代并清空预编辑；这样同批队列里尚未分发的
    /// 旧 `RawEvent::Ime` 会被 runtime 按世代丢弃，不会落到新焦点控件。
    pub fn invalidate_focus(&mut self) {
        self.epoch = self.next_epoch();
        self.clear();
    }

    /// 当前 IME 事实源的 HWND。
    pub fn source_hwnd(&self) -> Option<HWND> {
        self.source.map(|source| source as HWND)
    }

    /// 当前来源世代；0 仅表示尚未绑定过。
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// 当前是否处于组字态（含尚未写入串的 STARTCOMPOSITION）。
    pub fn is_composing(&self) -> bool {
        self.active || !self.composing.is_empty()
    }

    fn next_epoch(&self) -> u64 {
        self.epoch.wrapping_add(1).max(1)
    }

    /// 把 IME 事实源重绑到 `source`，并清掉上一来源的组字。
    ///
    /// 同一来源重复调用是幂等的：不推进 epoch、不清空正在组的内容。
    pub fn bind_source(&mut self, source: HWND) -> u64 {
        if self.source == Some(source as isize) {
            return self.epoch;
        }
        self.epoch = self.next_epoch();
        self.source = Some(source as isize);
        self.clear();
        self.epoch
    }

    /// 仅当当前来源仍是 `source` 时清空；返回是否发生了清空。
    pub fn clear_source_if(&mut self, source: HWND) -> bool {
        if self.source != Some(source as isize) {
            return false;
        }
        self.epoch = self.next_epoch();
        self.source = None;
        self.clear();
        true
    }
}

/// 从 lParam 取出本次 COMPOSITION 里可用的位掩码。
pub fn composition_flags(lparam: LPARAM) -> u32 {
    lparam as u32
}

/// 读 GCS_COMPSTR；空串时返回 None。
///
/// # Safety
///
/// 调用者必须保证：
/// - `hwnd` 是有效且未销毁的窗口句柄，并且**调用线程**是该窗口的创建线程
///   （IMM 上下文按线程绑定，跨线程调用 `ImmGetContext` 会拿到无效上下文）；
/// - `flag` 是 IMM 认识的 GCS_* 位（如 `GCS_COMPSTR` / `GCS_RESULTSTR`）。
///
/// 违反会导致：`ImmGetContext` 返回空指针（本函数已判空并返回 `None`，安全），
/// 或在错误的线程上读取到别的输入法上下文，返回垃圾 UTF-16 数据。
pub unsafe fn get_composition_string(hwnd: HWND, flag: u32) -> Option<Vec<u16>> {
    let himc = ImmGetContext(hwnd);
    if himc.is_null() {
        return None;
    }
    let bytes = ImmGetCompositionStringW(himc, flag, null_mut(), 0);
    if bytes <= 0 {
        ImmReleaseContext(hwnd, himc);
        return None;
    }
    let units = bytes as usize / 2;
    let mut buf = vec![0u16; units];
    let written =
        ImmGetCompositionStringW(himc, flag, buf.as_mut_ptr() as *mut c_void, bytes as u32);
    ImmReleaseContext(hwnd, himc);
    if written <= 0 {
        return None;
    }
    buf.truncate(written as usize / 2);
    Some(buf)
}

/// 读取 `GCS_COMPATTR` / `GCS_COMPCLAUSE` 等按字节计数的组合数据。
///
/// `ImmGetCompositionStringW` 的返回长度总是字节数；对属性/子句数组不能按
/// UTF-16 串解码。空数组或查询失败返回 `None`。
///
/// # Safety
///
/// 约束与 [`get_composition_string`] 相同：调用线程必须是窗口创建线程。
pub unsafe fn get_composition_bytes(hwnd: HWND, flag: u32) -> Option<Vec<u8>> {
    let himc = ImmGetContext(hwnd);
    if himc.is_null() {
        return None;
    }
    let bytes = ImmGetCompositionStringW(himc, flag, null_mut(), 0);
    if bytes <= 0 {
        ImmReleaseContext(hwnd, himc);
        return None;
    }
    let mut buf = vec![0u8; bytes as usize];
    let written =
        ImmGetCompositionStringW(himc, flag, buf.as_mut_ptr() as *mut c_void, bytes as u32);
    ImmReleaseContext(hwnd, himc);
    if written <= 0 {
        return None;
    }
    buf.truncate(written as usize);
    Some(buf)
}

/// 读取当前组合串光标位置（UTF-16 code unit）。
///
/// `ImmGetCompositionStringW(GCS_CURSORPOS)` 的返回值本身就是位置而不是
/// 字节数，因此不能套用 [`get_composition_string`] 的缓冲区协议。负值按
/// “平台未提供”处理。
///
/// # Safety
///
/// 约束与 [`get_composition_string`] 相同；调用线程必须是窗口创建线程。
pub unsafe fn get_composition_cursor(hwnd: HWND) -> Option<usize> {
    let himc = ImmGetContext(hwnd);
    if himc.is_null() {
        return None;
    }
    let position = ImmGetCompositionStringW(himc, GCS_CURSORPOS, null_mut(), 0);
    ImmReleaseContext(hwnd, himc);
    (position >= 0).then_some(position as usize)
}

/// UTF-16 code unit 偏移 → UTF-8 字节偏移。
///
/// 纯函数，便于在没有 IMM 的单元测试里验证代理对、越界与非法中间位置。
pub fn utf16_boundary_to_utf8(units: &[u16], position: usize) -> usize {
    let mut utf8 = 0usize;
    let mut utf16 = 0usize;
    for decoded in char::decode_utf16(units.iter().copied()) {
        if utf16 >= position {
            break;
        }
        let ch = decoded.unwrap_or(char::REPLACEMENT_CHARACTER);
        let units_for_char = ch.len_utf16();
        if utf16 + units_for_char > position {
            // 光标落在代理对内部：attach 到该标量之前，而不是伪造半个字符。
            break;
        }
        utf16 += units_for_char;
        utf8 += ch.len_utf8();
    }
    utf8
}

fn composition_attribute_from_byte(byte: u8) -> Option<CompositionAttribute> {
    match byte {
        0x00 => Some(CompositionAttribute::Input),
        0x01 => Some(CompositionAttribute::TargetConverted),
        0x02 => Some(CompositionAttribute::Converted),
        0x03 => Some(CompositionAttribute::TargetNotConverted),
        0x04 => Some(CompositionAttribute::InputError),
        0x05 => Some(CompositionAttribute::FixedConverted),
        _ => None,
    }
}

/// 把 IMM 的逐字符属性码转换为 UTF-8 字节区间，合并相邻同属性段。
///
/// Windows 文档把属性数组描述为"每个字符一项"，但字符串 API 返回 UTF-16
/// code unit。实现兼容两种常见长度口径：数组长度等于 UTF-16 code unit 数时
/// 按 code unit 起点取属性（代理对取首项），等于 Unicode 标量数时按标量取；
/// 其他畸形长度按 UTF-16 起点安全钳制。未知属性码会被保守忽略。
pub fn composition_attributes_utf8(
    units: &[u16],
    attributes: &[u8],
) -> Vec<CompositionAttributeRange> {
    if units.is_empty() || attributes.is_empty() {
        return Vec::new();
    }
    let mut scalars = Vec::new();
    let decoder = char::decode_utf16(units.iter().copied());
    let mut utf16_index = 0usize;
    for decoded in decoder {
        let ch = decoded.unwrap_or(char::REPLACEMENT_CHARACTER);
        let width = ch.len_utf16();
        scalars.push(utf16_index);
        utf16_index += width;
    }
    let per_unit = attributes.len() == units.len();
    let per_scalar = attributes.len() == scalars.len();
    let mut out: Vec<CompositionAttributeRange> = Vec::new();
    for (scalar_index, utf16_start) in scalars.into_iter().enumerate() {
        let raw = if per_unit {
            attributes.get(utf16_start).copied()
        } else if per_scalar {
            attributes.get(scalar_index).copied()
        } else {
            attributes
                .get(utf16_start)
                .or_else(|| attributes.get(scalar_index))
                .copied()
        };
        let Some(attribute) = raw.and_then(composition_attribute_from_byte) else {
            continue;
        };
        let Some(ch) = char::decode_utf16(units[utf16_start..].iter().copied())
            .next()
            .transpose()
            .ok()
            .flatten()
        else {
            continue;
        };
        let start = utf16_boundary_to_utf8(units, utf16_start);
        let end = utf16_boundary_to_utf8(units, utf16_start + ch.len_utf16());
        if start >= end {
            continue;
        }
        if let Some(previous) = out.last_mut() {
            if previous.end == start && previous.attribute == attribute {
                previous.end = end;
                continue;
            }
        }
        out.push(CompositionAttributeRange {
            start,
            end,
            attribute,
        });
    }
    out
}

/// 把 IMM 的 UTF-16 子句边界转换为相邻 UTF-8 字节区间。
///
/// 边界会钳制到组合串末尾、按数值排序并去重；少于两个有效边界时返回空。
pub fn composition_clauses_utf8(units: &[u16], clauses: &[u32]) -> Vec<CompositionClauseRange> {
    let mut boundaries: Vec<usize> = clauses
        .iter()
        .map(|&position| utf16_boundary_to_utf8(units, position as usize))
        .collect();
    boundaries.sort_unstable();
    boundaries.dedup();
    boundaries
        .windows(2)
        .filter_map(|pair| {
            let (start, end) = (pair[0], pair[1]);
            (start < end).then_some(CompositionClauseRange { start, end })
        })
        .collect()
}

/// 由"客户端坐标"构造两个 IME 表单（纯函数，便于单测）。
///
/// 两个 API 的坐标口径**不同**，这是审计 #5 记的坑：
/// - `ImmSetCompositionWindow` + `CFS_POINT` → **客户区**坐标；
/// - `ImmSetCandidateWindow` + `CFS_CANDIDATEPOS` → **屏幕**坐标。
///
/// 旧实现两处都用 `CFS_POINT` 且都传客户区坐标，于是：组合窗位置大致对，
/// 候选窗则完全不动（`CFS_POINT` 不是 `CandidateForm` 的合法位）。
fn ime_forms(client: POINT, screen: POINT) -> (CompositionForm, CandidateForm) {
    let composition = CompositionForm {
        style: CFS_POINT,
        current_position: client,
        area: [0; 4],
    };
    let candidate = CandidateForm {
        index: 0,
        style: CFS_CANDIDATEPOS,
        current_position: screen,
        area: [0; 4],
    };
    (composition, candidate)
}

/// 把候选窗/组合窗钉到光标处。
///
/// 输入 `x`/`y` 是**客户区**像素坐标（与 `UiTree` 的坐标系一致）；
/// 内部负责把候选窗那一份换算成屏幕坐标。
///
/// # Safety
///
/// 调用者必须保证：
/// - `hwnd` 有效且未销毁，且调用发生在该窗口的创建线程上（IMM 上下文按线程绑定）；
/// - `x`、`y` 落在合理范围内（超出 `i32` 表示范围会被截断）。
///
/// 违反会导致：`ImmGetContext` 返回空指针（本函数已判空返回，安全），
/// 或把候选窗钉到错误位置；不会造成内存不安全。
pub unsafe fn set_composition_position(hwnd: HWND, x: f32, y: f32) {
    let _ = try_set_composition_position(hwnd, x, y);
}

/// 尝试把候选窗/组合窗钉到光标处，并报告系统是否接受了本次定位。
///
/// 与 [`set_composition_position`] 的区别：本函数保留每一步的返回值，供调用方
/// 决定是否缓存“同一 HWND、同一坐标已应用”。`ImmGetContext` 在窗口失焦、IME
/// 被禁用或跨线程调用时可能返回空指针；此时不应把坐标记成已应用，否则下一帧
/// 会错误跳过重试，候选窗会留在旧位置。
///
/// 返回 `Some((screen_x, screen_y))` 表示系统接受了候选窗定位，并给出本次实际
/// 使用的屏幕坐标；候选窗定位失败时返回 `None`，调用方应保留未应用状态以便
/// 下一帧重试。组合窗定位是尽力而为，不参与成功判定；坐标换算失败时仍会退化
/// 为客户区坐标，不会返回失败。
///
/// # Safety
///
/// 约束与 [`set_composition_position`] 相同。
pub unsafe fn try_set_composition_position(hwnd: HWND, x: f32, y: f32) -> Option<(i32, i32)> {
    let himc = ImmGetContext(hwnd);
    if himc.is_null() {
        return None;
    }
    let client = POINT {
        x: x as i32,
        y: y as i32,
    };
    let (screen_x, screen_y) = composition_screen_position(hwnd, x, y);
    let screen = POINT {
        x: screen_x,
        y: screen_y,
    };
    let (composition, candidate) = ime_forms(client, screen);
    let _ = ImmSetCompositionWindow(himc, &composition);
    let candidate_ok = ImmSetCandidateWindow(himc, &candidate) != 0;
    ImmReleaseContext(hwnd, himc);
    candidate_ok.then_some((screen_x, screen_y))
}

/// 把客户区候选点换算为屏幕坐标。
///
/// 这是候选窗缓存的身份键：窗口移动后客户区坐标可能不变，但屏幕坐标会变，
/// 必须重新提交给 IMM。`ClientToScreen` 失败时退回输入值，保持与旧路径一致的
/// “尽量不动也不报错”行为。
///
/// # Safety
///
/// `hwnd` 必须有效且调用发生在该窗口的 UI 线程上。
pub unsafe fn composition_screen_position(hwnd: HWND, x: f32, y: f32) -> (i32, i32) {
    let mut screen = POINT {
        x: x as i32,
        y: y as i32,
    };
    let ok = windows_sys::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut screen);
    if ok == 0 {
        (x as i32, y as i32)
    } else {
        (screen.x, screen.y)
    }
}

/// 取消当前窗口上的系统 IME 组合。
///
/// 自定义控件在**同一个 HWND** 内切换键盘焦点时，Win32 不会自动结束输入法
/// 组合：微软拼音的 `SoPY_Comp` 候选窗会继续停留在旧插入符旁，随后在另一个
/// 控件里输入时还会复用旧组合。框架必须在内部焦点变化时显式通知 IMM/TSF。
///
/// 返回 `true` 表示系统接受取消请求；没有 IMM 上下文或输入法拒绝时返回
/// `false`。调用方仍应清掉自己的预编辑镜像，不能把返回值当成焦点切换的
/// 成败依据。
///
/// # Safety
///
/// `hwnd` 必须有效、未销毁，且调用发生在创建该窗口的 UI 线程上。
/// `ImmGetContext` 的上下文按线程绑定；跨线程调用只会静默返回空指针或
/// 操作错误的输入法上下文，不会造成内存不安全。
pub unsafe fn cancel_composition(hwnd: HWND) -> bool {
    let himc = ImmGetContext(hwnd);
    if himc.is_null() {
        return false;
    }
    let cancelled = ImmNotifyIME(himc, NI_COMPOSITIONSTR, CPS_CANCEL, 0) != 0;
    let candidate_closed = ImmNotifyIME(himc, NI_CLOSECANDIDATE, 0, 0) != 0;
    ImmReleaseContext(hwnd, himc);
    cancelled || candidate_closed
}

#[cfg(test)]
mod ime_form_tests {
    use super::*;

    /// 两个表单的坐标口径与 style 位必须**各自正确**（审计 #5 的回归）。
    #[test]
    fn composition_uses_client_coords_candidate_uses_screen_coords() {
        let client = POINT { x: 10, y: 20 };
        let screen = POINT { x: 510, y: 320 };
        let (composition, candidate) = ime_forms(client, screen);

        assert_eq!(
            composition.style, CFS_POINT,
            "ImmSetCompositionWindow 要 CFS_POINT"
        );
        assert_eq!(
            (
                composition.current_position.x,
                composition.current_position.y
            ),
            (10, 20),
            "组合窗要**客户区**坐标"
        );

        assert_eq!(
            candidate.style, CFS_CANDIDATEPOS,
            "ImmSetCandidateWindow 要 CFS_CANDIDATEPOS；用 CFS_POINT 候选窗根本不动"
        );
        assert_ne!(
            candidate.style, CFS_POINT,
            "两条路径的 style 不能相同 —— 相同就意味着把 0x0002 传给了候选窗（旧 bug）"
        );
        assert_eq!(
            (candidate.current_position.x, candidate.current_position.y),
            (510, 320),
            "候选窗要**屏幕**坐标"
        );
    }
}

/// 消息处理结果：由主循环决定副作用（写 PTY / 重绘）。
#[derive(Debug, PartialEq)]
pub enum ImeAction {
    /// 没处理，交给 DefWindowProc。
    Unhandled,
    /// 已处理，只需重绘（组合串变了）。
    Redraw,
    /// 已处理，需要把这段文字写进 PTY。
    Commit(String),
}

/// 消息路由：把 WM_IME_* 翻译成 [`ImeAction`]。
///
/// # Safety
///
/// 调用者必须保证：
/// - `hwnd` 有效且未销毁，且调用发生在该窗口的创建线程上；
/// - `msg` 必须是 `WM_IME_STARTCOMPOSITION` / `WM_IME_COMPOSITION` /
///   `WM_IME_ENDCOMPOSITION` 之一 —— `lparam` 的解释随 `msg` 变化，
///   对普通消息调用会把 `lparam` 当位掩码解析；
/// - `lparam` 必须来自对应 `msg` 的窗口过程调用（不可伪造）。
///
/// 违反会导致：把任意整数当 GCS 位掩码，进而调用 `ImmGetCompositionStringW`
/// 读取不存在的组合串（返回错误码，本函数会降级为 `Redraw`），
/// 或对错误窗口取上下文导致候选窗错位；不会造成内存不安全。
pub unsafe fn handle_ime_message(
    hwnd: HWND,
    msg: u32,
    lparam: LPARAM,
    state: &mut ImeState,
) -> ImeAction {
    match msg {
        WM_IME_STARTCOMPOSITION => {
            state.active = true;
            state.composing.clear();
            state.attributes.clear();
            state.clauses.clear();
            state.cursor_utf16 = None;
            ImeAction::Redraw
        }
        WM_IME_COMPOSITION => {
            let flags = composition_flags(lparam);

            // 先处理提交串：选定的汉字交给主循环写 PTY。
            if flags & GCS_RESULTSTR != 0 {
                let committed = get_composition_string(hwnd, GCS_RESULTSTR)
                    .map(|text| String::from_utf16_lossy(&text))
                    .filter(|s| !s.is_empty());
                state.composing.clear();
                state.attributes.clear();
                state.clauses.clear();
                state.cursor_utf16 = None;
                state.active = false;
                return match committed {
                    Some(text) => ImeAction::Commit(text),
                    None => ImeAction::Redraw,
                };
            }

            // 再更新组合串：只进覆盖层，绝不进 Grid。
            if flags & GCS_COMPSTR != 0 {
                match get_composition_string(hwnd, GCS_COMPSTR) {
                    Some(text) => {
                        state.composing = text;
                        state.attributes.clear();
                        state.clauses.clear();
                        state.active = !state.composing.is_empty();
                        state.cursor_utf16 = if state.active {
                            get_composition_cursor(hwnd)
                        } else {
                            None
                        };
                        if state.active {
                            if flags & GCS_COMPATTR != 0 {
                                state.attributes =
                                    get_composition_bytes(hwnd, GCS_COMPATTR).unwrap_or_default();
                            }
                            if flags & GCS_COMPCLAUSE != 0 {
                                if let Some(bytes) = get_composition_bytes(hwnd, GCS_COMPCLAUSE) {
                                    state.clauses = bytes
                                        .chunks_exact(4)
                                        .map(|chunk| {
                                            u32::from_ne_bytes([
                                                chunk[0], chunk[1], chunk[2], chunk[3],
                                            ])
                                        })
                                        .collect();
                                }
                            }
                        }
                    }
                    None => state.clear(),
                }
                return ImeAction::Redraw;
            }
            if flags & GCS_COMPATTR != 0 && state.active {
                state.attributes = get_composition_bytes(hwnd, GCS_COMPATTR).unwrap_or_default();
            }
            if flags & GCS_COMPCLAUSE != 0 && state.active {
                state.clauses = get_composition_bytes(hwnd, GCS_COMPCLAUSE)
                    .map(|bytes| {
                        bytes
                            .chunks_exact(4)
                            .map(|chunk| {
                                u32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])
                            })
                            .collect()
                    })
                    .unwrap_or_default();
            }
            if flags & GCS_CURSORPOS != 0 {
                state.cursor_utf16 = get_composition_cursor(hwnd);
                return ImeAction::Redraw;
            }
            ImeAction::Redraw
        }
        WM_IME_ENDCOMPOSITION => {
            state.clear();
            ImeAction::Redraw
        }
        _ => ImeAction::Unhandled,
    }
}

/// 让编译器闭嘴：`WPARAM` / `LRESULT` 在签名里保留以便未来扩展。
// 归类：编译见证 —— `_unused` 用来证明若干类型被使用，不是运行路径
#[allow(dead_code)]
fn _unused(_: WPARAM, _: LRESULT) {}

#[cfg(test)]
mod ime_source_tests {
    use super::{
        composition_attributes_utf8, composition_clauses_utf8, handle_ime_message,
        utf16_boundary_to_utf8, ImeAction, ImeState, WM_IME_ENDCOMPOSITION,
    };
    use windows_sys::Win32::Foundation::HWND;
    use y901_ui::{CompositionAttribute, CompositionAttributeRange, CompositionClauseRange};

    fn hwnd(value: usize) -> HWND {
        value as HWND
    }

    #[test]
    fn source_rebind_is_monotonic_and_clears_composition() {
        let mut state = ImeState::default();
        assert_eq!(state.epoch(), 0);

        let first = state.bind_source(hwnd(0x101));
        state.composing.extend_from_slice(&[0x4E2D]);
        state.active = true;
        assert_eq!(state.bind_source(hwnd(0x101)), first, "同一来源必须幂等");
        assert!(state.active, "幂等重绑不得清掉当前组字");

        let second = state.bind_source(hwnd(0x202));
        assert!(second > first);
        assert_eq!(state.source_hwnd(), Some(hwnd(0x202)));
        assert!(!state.active, "焦点交接必须清掉旧来源组字");
    }

    #[test]
    fn only_current_source_can_be_cleared() {
        let mut state = ImeState::default();
        let first = state.bind_source(hwnd(0x101));
        assert!(!state.clear_source_if(hwnd(0x202)));
        assert_eq!(state.epoch(), first);
        assert!(state.clear_source_if(hwnd(0x101)));
        assert!(state.epoch() > first);
        assert_eq!(state.source_hwnd(), None);
    }

    #[test]
    fn focus_change_advances_epoch_without_rebinding_source() {
        let mut state = ImeState::default();
        let source = hwnd(0x101);
        let first = state.bind_source(source);
        state.composing.extend_from_slice(&[0x4E2D]);
        state.active = true;

        state.invalidate_focus();

        assert!(state.epoch() > first);
        assert_eq!(state.source_hwnd(), Some(source));
        assert!(!state.active);
        assert!(state.composing.is_empty());
        assert_eq!(state.composing_cursor_utf8(), None);
    }

    #[test]
    fn end_composition_requests_redraw_with_empty_composition() {
        let mut state = ImeState::default();
        state.composing.extend_from_slice(&[0x4E2D]);
        state.active = true;

        let action =
            unsafe { handle_ime_message(hwnd(0x101), WM_IME_ENDCOMPOSITION, 0, &mut state) };

        assert_eq!(action, ImeAction::Redraw);
        assert!(state.composing.is_empty());
        assert!(!state.active);
        assert_eq!(state.composing_cursor_utf8(), None);
    }

    #[test]
    fn utf16_cursor_converts_to_utf8_boundaries() {
        // "ni"、单 BMP 汉字、代理对 emoji 与混合串。
        assert_eq!(utf16_boundary_to_utf8(&[], 0), 0);
        assert_eq!(utf16_boundary_to_utf8(&[], 99), 0);
        assert_eq!(utf16_boundary_to_utf8(&['n' as u16, 'i' as u16], 1), 1);
        assert_eq!(utf16_boundary_to_utf8(&['n' as u16, 'i' as u16], 99), 2);
        let han = "\u{4E2D}".encode_utf16().collect::<Vec<_>>();
        assert_eq!(utf16_boundary_to_utf8(&han, 0), 0);
        assert_eq!(utf16_boundary_to_utf8(&han, 1), 3);
        let emoji: Vec<u16> = "a\u{1F600}b".encode_utf16().collect();
        assert_eq!(emoji.len(), 4);
        assert_eq!(utf16_boundary_to_utf8(&emoji, 1), 1);
        assert_eq!(
            utf16_boundary_to_utf8(&emoji, 2),
            1,
            "代理对内部位置必须吸附到字符之前"
        );
        assert_eq!(utf16_boundary_to_utf8(&emoji, 3), 5);
        assert_eq!(utf16_boundary_to_utf8(&emoji, 4), 6);
    }

    #[test]
    fn composing_cursor_is_cleared_with_the_composition() {
        let mut state = ImeState {
            composing: "a\u{1F600}b".encode_utf16().collect(),
            cursor_utf16: Some(3),
            attributes: vec![0, 1, 2, 4],
            clauses: vec![0, 1, 3, 4],
            active: true,
            ..ImeState::default()
        };
        assert_eq!(state.composing_cursor_utf8(), Some(5));
        assert_eq!(
            state.composing_attributes_utf8(),
            vec![
                CompositionAttributeRange {
                    start: 0,
                    end: 1,
                    attribute: CompositionAttribute::Input,
                },
                CompositionAttributeRange {
                    start: 1,
                    end: 5,
                    attribute: CompositionAttribute::TargetConverted,
                },
                CompositionAttributeRange {
                    start: 5,
                    end: 6,
                    attribute: CompositionAttribute::InputError,
                },
            ],
            "代理对 span 不得被拆成非法 UTF-8 边界"
        );
        assert_eq!(
            state.composing_clauses_utf8(),
            vec![
                CompositionClauseRange { start: 0, end: 1 },
                CompositionClauseRange { start: 1, end: 5 },
                CompositionClauseRange { start: 5, end: 6 },
            ]
        );
        state.clear();
        assert_eq!(state.composing_cursor_utf8(), None);
        assert!(state.composing_attributes_utf8().is_empty());
        assert!(state.composing_clauses_utf8().is_empty());
        assert!(!state.is_composing());
    }

    #[test]
    fn composition_attributes_accept_utf16_and_scalar_lengths_and_coalesce() {
        let units: Vec<u16> = "a\u{1F600}\u{4E2D}".encode_utf16().collect();
        assert_eq!(units.len(), 4);
        assert_eq!(
            composition_attributes_utf8(&units, &[0, 1, 2, 4]),
            vec![
                CompositionAttributeRange {
                    start: 0,
                    end: 1,
                    attribute: CompositionAttribute::Input,
                },
                CompositionAttributeRange {
                    start: 1,
                    end: 5,
                    attribute: CompositionAttribute::TargetConverted,
                },
                CompositionAttributeRange {
                    start: 5,
                    end: 8,
                    attribute: CompositionAttribute::InputError,
                },
            ],
            "UTF-16 长度属性表必须把代理对当作一个 UTF-8 标量区间"
        );
        assert_eq!(
            composition_attributes_utf8(&units, &[2, 5, 3]),
            vec![
                CompositionAttributeRange {
                    start: 0,
                    end: 1,
                    attribute: CompositionAttribute::Converted,
                },
                CompositionAttributeRange {
                    start: 1,
                    end: 5,
                    attribute: CompositionAttribute::FixedConverted,
                },
                CompositionAttributeRange {
                    start: 5,
                    end: 8,
                    attribute: CompositionAttribute::TargetNotConverted,
                },
            ],
            "标量长度属性表也必须精确映射"
        );
        let ascii: Vec<u16> = "abc".encode_utf16().collect();
        assert_eq!(
            composition_attributes_utf8(&ascii, &[1, 1, 2]),
            vec![
                CompositionAttributeRange {
                    start: 0,
                    end: 2,
                    attribute: CompositionAttribute::TargetConverted,
                },
                CompositionAttributeRange {
                    start: 2,
                    end: 3,
                    attribute: CompositionAttribute::Converted,
                },
            ],
            "相邻同属性段必须合并，不能逐字符膨胀"
        );
        assert_eq!(
            composition_attributes_utf8(&ascii, &[0, 0x7f, 0]),
            vec![
                CompositionAttributeRange {
                    start: 0,
                    end: 1,
                    attribute: CompositionAttribute::Input,
                },
                CompositionAttributeRange {
                    start: 2,
                    end: 3,
                    attribute: CompositionAttribute::Input,
                },
            ],
            "未知属性码必须保守忽略，不能伪造为已知语义"
        );
    }

    #[test]
    fn composition_clauses_clamp_sort_and_dedupe_boundaries() {
        let units: Vec<u16> = "a\u{1F600}\u{4E2D}".encode_utf16().collect();
        assert_eq!(
            composition_clauses_utf8(&units, &[99, 3, 0, 1, 3]),
            vec![
                CompositionClauseRange { start: 0, end: 1 },
                CompositionClauseRange { start: 1, end: 5 },
                CompositionClauseRange { start: 5, end: 8 },
            ]
        );
        assert!(composition_clauses_utf8(&units, &[0]).is_empty());
        assert!(composition_clauses_utf8(&[], &[0, 1]).is_empty());
    }
}
