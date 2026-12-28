//! Win32 Text Services Framework (TSF) 适配层。
//!
//! 本模块把 [`super::tsf_state::TsfDocument`] 纯状态机桥接到
//! `ITextStoreACP` / `ITfContextOwnerCompositionSink` COM 接口，并管理线程级
//! TSF 会话与每个窗口来源（主窗口或原生弹层）的 document manager 生命周期。
//!
//! **重入纪律**：绝不在持有 `TsfSession` / `TsfShared` 的 `RefCell` borrow 时
//! 调用可能同步回调的 TSF/COM/sink 方法。需要外部调用时先克隆接口并释放
//! borrow；所有状态机 effect 在 borrow 外转换为 `RawEvent` 与 sink 通知。

use std::cell::{Ref, RefCell, RefMut};
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::Rc;

use windows::core::{
    implement, Error as WinError, IUnknown, Interface, Ref as WinRef, Result as WinResult, BOOL,
    HRESULT, PCWSTR, PWSTR,
};
use windows::Win32::Foundation::{
    E_INVALIDARG, E_NOTIMPL, E_POINTER, E_UNEXPECTED, HWND, POINT, RECT, S_OK,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IDataObject, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::System::Ole::{CONNECT_E_ADVISELIMIT, CONNECT_E_NOCONNECTION};
use windows::Win32::UI::TextServices::{
    CLSID_TF_ThreadMgr, ITextStoreACP, ITextStoreACPSink, ITextStoreACP_Impl, ITfCategoryMgr,
    ITfCompositionView, ITfContext, ITfContextOwnerCompositionServices,
    ITfContextOwnerCompositionSink, ITfContextOwnerCompositionSink_Impl, ITfDisplayAttributeMgr,
    ITfDocumentMgr, ITfRange, ITfRangeACP, ITfSource, ITfThreadMgr, GUID_PROP_ATTRIBUTE,
    TEXT_STORE_LOCK_FLAGS, TF_POPF_ALL, TS_AE_END, TS_AE_NONE, TS_AE_START, TS_AS_ATTR_CHANGE,
    TS_AS_LAYOUT_CHANGE, TS_AS_SEL_CHANGE, TS_AS_STATUS_CHANGE, TS_AS_TEXT_CHANGE, TS_ATTRVAL,
    TS_DEFAULT_SELECTION, TS_E_FORMAT, TS_E_INVALIDPOS, TS_E_NOINTERFACE, TS_E_NOLAYOUT,
    TS_E_NOLOCK, TS_E_NOSELECTION, TS_E_NOSERVICE, TS_E_READONLY, TS_E_SYNCHRONOUS, TS_LC_CHANGE,
    TS_RT_PLAIN, TS_RUNINFO, TS_SD_READONLY, TS_SELECTIONSTYLE, TS_SELECTION_ACP,
    TS_SS_NOHIDDENTEXT, TS_STATUS, TS_ST_NONE, TS_S_ASYNC, TS_TEXTCHANGE,
};
use y901_runtime::RawEvent;
use y901_ui::{Composition, Rect, TextStoreRevision, TextStoreSnapshot};

use super::tsf_display::{checked_extent, create_metadata_managers, request_composition_metadata};
use super::tsf_metadata::TsfCompositionMetadata;
use super::tsf_state::{
    ActiveEnd, LockRequestDecision, SelectionAcp, SelectionSyncRequest, StoreError, TsfDocument,
    TsfEffect, TsfGeometry,
};

const TSF_VIEW_COOKIE: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct SourceKey {
    owner: isize,
    source: isize,
}

fn win_hwnd(raw: isize) -> windows_sys::Win32::Foundation::HWND {
    raw as *mut c_void
}

fn tsf_hwnd(raw: isize) -> HWND {
    HWND(raw as *mut c_void)
}

/// 把 owner 客户区像素矩形换算成屏幕坐标 caret 矩形。
///
/// 任何非有限值或 `ClientToScreen` 失败都返回 `None`，不伪造屏幕坐标。
pub(crate) fn caret_screen_rect(owner: isize, rect: Rect) -> Option<Rect> {
    if !rect.x.is_finite() || !rect.y.is_finite() || !rect.w.is_finite() || !rect.h.is_finite() {
        return None;
    }
    let mut point = windows_sys::Win32::Foundation::POINT {
        x: rect.x.round() as i32,
        y: rect.y.round() as i32,
    };
    let ok =
        unsafe { windows_sys::Win32::Graphics::Gdi::ClientToScreen(win_hwnd(owner), &mut point) };
    (ok != 0).then(|| Rect::new(point.x as f32, point.y as f32, rect.w, rect.h))
}

/// 取指定原生窗口的客户区屏幕矩形；窗口已销毁或坐标换算失败时返回 `None`。
pub(crate) fn screen_rect_for_window(hwnd: isize) -> Option<Rect> {
    let mut client = windows_sys::Win32::Foundation::RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let ok = unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect(win_hwnd(hwnd), &mut client)
    };
    if ok == 0 {
        return None;
    }
    let mut origin = windows_sys::Win32::Foundation::POINT {
        x: client.left,
        y: client.top,
    };
    let mut corner = windows_sys::Win32::Foundation::POINT {
        x: client.right,
        y: client.bottom,
    };
    let ok_origin =
        unsafe { windows_sys::Win32::Graphics::Gdi::ClientToScreen(win_hwnd(hwnd), &mut origin) };
    let ok_corner =
        unsafe { windows_sys::Win32::Graphics::Gdi::ClientToScreen(win_hwnd(hwnd), &mut corner) };
    if ok_origin == 0 || ok_corner == 0 {
        return None;
    }
    Some(Rect::new(
        origin.x as f32,
        origin.y as f32,
        (corner.x - origin.x) as f32,
        (corner.y - origin.y) as f32,
    ))
}

fn store_error(err: StoreError) -> WinError {
    let hr = match err {
        StoreError::NoLock => TS_E_NOLOCK,
        StoreError::ReadOnly => TS_E_READONLY,
        StoreError::InvalidPos => TS_E_INVALIDPOS,
        StoreError::InvalidArgument => E_INVALIDARG,
        StoreError::NoLayout => TS_E_NOLAYOUT,
    };
    WinError::from_hresult(hr)
}

fn borrow_shared(shared: &Rc<RefCell<TsfShared>>) -> WinResult<RefMut<'_, TsfShared>> {
    shared
        .try_borrow_mut()
        .map_err(|_| WinError::from_hresult(E_UNEXPECTED))
}

fn borrow_shared_ref(shared: &Rc<RefCell<TsfShared>>) -> WinResult<Ref<'_, TsfShared>> {
    shared
        .try_borrow()
        .map_err(|_| WinError::from_hresult(E_UNEXPECTED))
}

struct TsfShared {
    owner: isize,
    source: isize,
    doc: TsfDocument,
    focus_id: Option<String>,
    sink: Option<ITextStoreACPSink>,
    sink_identity: isize,
    sink_mask: u32,
    in_lock: u32,
    suppress_publish: bool,
    pending_selection: Option<PendingSelectionSync>,
}

struct PendingSelectionSync {
    focus_id: Option<String>,
    request: SelectionSyncRequest,
}

impl TsfShared {
    fn new(key: SourceKey) -> Self {
        Self {
            owner: key.owner,
            source: key.source,
            doc: TsfDocument::default(),
            focus_id: None,
            sink: None,
            sink_identity: 0,
            sink_mask: 0,
            in_lock: 0,
            suppress_publish: false,
            pending_selection: None,
        }
    }
}

#[implement(ITextStoreACP, ITfContextOwnerCompositionSink, Agile = false)]
struct TsfComStore {
    shared: Rc<RefCell<TsfShared>>,
}

fn read_pcwstr(pch: &PCWSTR, cch: u32) -> WinResult<Vec<u16>> {
    if cch == 0 {
        return Ok(Vec::new());
    }
    if pch.is_null() {
        return Err(WinError::from_hresult(E_POINTER));
    }
    let len = usize::try_from(cch).map_err(|_| WinError::from_hresult(E_INVALIDARG))?;
    // SAFETY: TSF 契约保证 cch > 0 时 pch 指向至少 cch 个 UTF-16 code unit。
    Ok(unsafe { std::slice::from_raw_parts(pch.0, len) }.to_vec())
}

fn active_end_from_tsf(ase: windows::Win32::UI::TextServices::TsActiveSelEnd) -> Option<ActiveEnd> {
    if ase == TS_AE_START {
        Some(ActiveEnd::Start)
    } else if ase == TS_AE_END {
        Some(ActiveEnd::End)
    } else if ase == TS_AE_NONE {
        Some(ActiveEnd::None)
    } else {
        None
    }
}

fn active_end_to_tsf(end: ActiveEnd) -> windows::Win32::UI::TextServices::TsActiveSelEnd {
    match end {
        ActiveEnd::None => TS_AE_NONE,
        ActiveEnd::Start => TS_AE_START,
        ActiveEnd::End => TS_AE_END,
    }
}

fn rect_to_win(rect: Rect) -> RECT {
    RECT {
        left: rect.x.round() as i32,
        top: rect.y.round() as i32,
        right: (rect.x + rect.w).round() as i32,
        bottom: (rect.y + rect.h).round() as i32,
    }
}

fn push_empty_preedit_if_current(owner: isize, source: isize) {
    let Some(epoch) = crate::window::current_ime_epoch_if_source(win_hwnd(owner), win_hwnd(source))
    else {
        return;
    };
    crate::window::push(
        win_hwnd(owner),
        RawEvent::ImePreedit {
            preedit: Composition::empty(),
            epoch,
        },
    );
}

fn publish_effects(
    owner: isize,
    effects: Vec<TsfEffect>,
    epoch: u64,
    sink: Option<ITextStoreACPSink>,
    sink_mask: u32,
) {
    if effects.is_empty() {
        return;
    }
    let mut changes = Vec::new();
    let mut attribute_changes = Vec::new();
    let mut selection_changed = false;
    let mut layout_changed = false;
    let mut status_change = None;
    for effect in effects {
        match effect {
            TsfEffect::Preedit(preedit) => {
                crate::window::push(win_hwnd(owner), RawEvent::ImePreedit { preedit, epoch });
            }
            TsfEffect::Replace(request) => {
                crate::window::push(win_hwnd(owner), RawEvent::ImeReplace { request });
            }
            TsfEffect::TextChange(change) => {
                if sink_mask & TS_AS_TEXT_CHANGE != 0 {
                    changes.push(change);
                }
            }
            TsfEffect::AttrsChange { start, end } => {
                if sink_mask & TS_AS_ATTR_CHANGE != 0 {
                    attribute_changes.push((start, end));
                }
            }
            TsfEffect::SelectionChange => {
                if sink_mask & TS_AS_SEL_CHANGE != 0 {
                    selection_changed = true;
                }
            }
            TsfEffect::LayoutChange => {
                if sink_mask & TS_AS_LAYOUT_CHANGE != 0 {
                    layout_changed = true;
                }
            }
            TsfEffect::StatusChange { read_only } => {
                if sink_mask & TS_AS_STATUS_CHANGE != 0 {
                    status_change = Some(if read_only { TS_SD_READONLY } else { 0 });
                }
            }
        }
    }
    let Some(sink) = sink else {
        return;
    };
    for change in changes {
        let ts = TS_TEXTCHANGE {
            acpStart: change.start,
            acpOldEnd: change.old_end,
            acpNewEnd: change.new_end,
        };
        // SAFETY: sink 是本 store 已 advise 的 TSF sink；调用时未持有任何状态 borrow。
        let _ = unsafe { sink.OnTextChange(TS_ST_NONE, &ts) };
    }
    for (start, end) in attribute_changes {
        let attributes = [GUID_PROP_ATTRIBUTE];
        // SAFETY: sink 是本 store 已 advise 的 TSF sink；所有状态 borrow 已释放。
        let _ = unsafe { sink.OnAttrsChange(start, end, &attributes) };
    }
    if selection_changed {
        // SAFETY: 同上；TSF 回调可能重入 store，但所有 borrow 已在此前释放。
        let _ = unsafe { sink.OnSelectionChange() };
    }
    if layout_changed {
        // SAFETY: 同上；所有状态 borrow 已释放，cookie 与 GetActiveView 保持一致。
        let _ = unsafe { sink.OnLayoutChange(TS_LC_CHANGE, TSF_VIEW_COOKIE) };
    }
    if let Some(flags) = status_change {
        // SAFETY: 同上；只传递当前只读动态标志。
        let _ = unsafe { sink.OnStatusChange(flags) };
    }
}

fn flush_and_publish(shared: &Rc<RefCell<TsfShared>>) {
    let (effects, epoch, sink, mask) = {
        let Ok(mut state) = shared.try_borrow_mut() else {
            return;
        };
        if state.suppress_publish || state.in_lock > 0 {
            return;
        }
        state.doc.flush();
        let effects = state.doc.drain_effects();
        let epoch = state.doc.epoch();
        let sink = state.sink.clone();
        let mask = state.sink_mask;
        (effects, epoch, sink, mask)
    };
    publish_effects(
        shared.try_borrow().map(|state| state.owner).unwrap_or(0),
        effects,
        epoch,
        sink,
        mask,
    );
}

fn finish_mutation(shared: &Rc<RefCell<TsfShared>>) {
    let flush_now = shared
        .try_borrow()
        .is_ok_and(|state| !state.suppress_publish && state.in_lock == 0);
    if flush_now {
        flush_and_publish(shared);
    }
}

fn read_extent(range: &ITfRange) -> Option<(i32, i32)> {
    let acp = range.cast::<ITfRangeACP>().ok()?;
    let mut anchor = 0i32;
    let mut cch = 0i32;
    // SAFETY: range 由 TSF 提供；两个 out 参数都指向本栈帧有效局部变量。
    unsafe { acp.GetExtent(&mut anchor, &mut cch) }.ok()?;
    if anchor < 0 || cch < 0 || anchor.checked_add(cch).is_none() {
        return None;
    }
    Some((anchor, cch))
}

fn composition_extent(composition: &ITfCompositionView) -> Option<(i32, i32)> {
    // SAFETY: composition 是 TSF 传入的有效接口。
    let range = unsafe { composition.GetRange() }.ok()?;
    read_extent(&range)
}

fn terminate_all_compositions(context: &ITfContext) {
    let Ok(services) = context.cast::<ITfContextOwnerCompositionServices>() else {
        return;
    };
    // SAFETY: context 有效；services 的枚举只在当前 UI 线程使用。
    let Ok(enumeration) = (unsafe { services.EnumCompositions() }) else {
        return;
    };
    loop {
        let mut views: [Option<ITfCompositionView>; 1] = [None];
        let mut fetched = 0u32;
        let next = unsafe { enumeration.Next(&mut views, &mut fetched) };
        if next.is_err() || fetched == 0 {
            break;
        }
        let Some(view) = views[0].take() else {
            break;
        };
        // SAFETY: view 来自本 context 的 composition 枚举。
        let _ = unsafe { services.TerminateComposition(&view) };
    }
}

fn cancel_document_for_focus_change(shared: &Rc<RefCell<TsfShared>>) -> bool {
    let Ok(mut state) = shared.try_borrow_mut() else {
        return false;
    };
    state.suppress_publish = true;
    let _ = state.doc.cancel_for_focus_change();
    let epoch = state.doc.epoch();
    state.doc.sync_snapshot(epoch, None);
    let effects = state.doc.drain_effects();
    effects.iter().any(|effect| {
        matches!(
            effect,
            TsfEffect::Preedit(composition) if !composition.is_active()
        )
    })
}

fn finish_suppressed_cancel(shared: &Rc<RefCell<TsfShared>>) {
    if let Ok(mut state) = shared.try_borrow_mut() {
        state.suppress_publish = false;
    }
    flush_and_publish(shared);
}

struct SourceControl {
    doc_mgr: ITfDocumentMgr,
    context: ITfContext,
    shared: Rc<RefCell<TsfShared>>,
}

impl SourceControl {
    fn from_source(source: &TsfSource) -> Self {
        Self {
            doc_mgr: source.doc_mgr.clone(),
            context: source.context.clone(),
            shared: source.shared.clone(),
        }
    }
}

struct TsfSource {
    doc_mgr: ITfDocumentMgr,
    context: ITfContext,
    sink_cookie: u32,
    shared: Rc<RefCell<TsfShared>>,
    active: bool,
}

#[derive(Default)]
enum SessionState {
    #[default]
    Uninitialized,
    Ready,
    Unavailable,
}

#[derive(Default)]
struct TsfSession {
    state: SessionState,
    com_initialized: bool,
    thread_mgr: Option<ITfThreadMgr>,
    client_id: u32,
    category_mgr: Option<ITfCategoryMgr>,
    display_attribute_mgr: Option<ITfDisplayAttributeMgr>,
    sources: HashMap<SourceKey, TsfSource>,
    active: Option<SourceKey>,
}

struct TsfMetadataHandles {
    context: ITfContext,
    client_id: u32,
    category_mgr: ITfCategoryMgr,
    display_attribute_mgr: ITfDisplayAttributeMgr,
}

impl TsfSession {
    fn ensure_ready(&mut self) -> bool {
        match self.state {
            SessionState::Ready => return true,
            SessionState::Unavailable => return false,
            SessionState::Uninitialized => {}
        }
        self.state = SessionState::Unavailable;
        // SAFETY: `None` 是 CoInitializeEx 规定的保留参数；标志由固定常量组成。
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        if hr.is_err() {
            // RPC_E_CHANGED_MODE 或其它 COM 初始化失败：完整回退 IMM32，
            // 不调用 CoUninitialize，也不在同一线程再次尝试 TSF。
            return false;
        }
        self.com_initialized = true;
        // SAFETY: COM 已在本线程初始化；CLSID 为系统 TSF 线程管理器。
        let thread_mgr: ITfThreadMgr = match unsafe {
            CoCreateInstance(&CLSID_TF_ThreadMgr, None::<&IUnknown>, CLSCTX_INPROC_SERVER)
        } {
            Ok(thread_mgr) => thread_mgr,
            Err(_) => {
                self.release_com();
                return false;
            }
        };
        // SAFETY: thread_mgr 是本线程新建的 TSF 管理器。
        let client_id = match unsafe { thread_mgr.Activate() } {
            Ok(client_id) => client_id,
            Err(_) => {
                drop(thread_mgr);
                self.release_com();
                return false;
            }
        };
        let (category_mgr, display_attribute_mgr) = create_metadata_managers();
        self.thread_mgr = Some(thread_mgr);
        self.client_id = client_id;
        self.category_mgr = category_mgr;
        self.display_attribute_mgr = display_attribute_mgr;
        self.state = SessionState::Ready;
        true
    }

    fn release_com(&mut self) {
        if self.com_initialized {
            // SAFETY: 只有本会话成功调用过 CoInitializeEx 才走到这里。
            unsafe { CoUninitialize() };
            self.com_initialized = false;
        }
    }

    fn source_control(&self, key: SourceKey) -> Option<SourceControl> {
        self.sources.get(&key).map(SourceControl::from_source)
    }

    fn metadata_handles(&self, key: SourceKey) -> Option<TsfMetadataHandles> {
        let source = self.sources.get(&key)?;
        Some(TsfMetadataHandles {
            context: source.context.clone(),
            client_id: self.client_id,
            category_mgr: self.category_mgr.clone()?,
            display_attribute_mgr: self.display_attribute_mgr.clone()?,
        })
    }

    fn ensure_source(&mut self, key: SourceKey) -> Option<Rc<RefCell<TsfShared>>> {
        if let Some(source) = self.sources.get(&key) {
            return Some(source.shared.clone());
        }
        if !self.ensure_ready() {
            return None;
        }
        let thread_mgr = self.thread_mgr.as_ref()?.clone();
        // SAFETY: thread_mgr 有效且调用发生在 UI 线程。
        let doc_mgr = unsafe { thread_mgr.CreateDocumentMgr() }.ok()?;
        let shared = Rc::new(RefCell::new(TsfShared::new(key)));
        let store: ITextStoreACP = TsfComStore {
            shared: shared.clone(),
        }
        .into();
        let unknown: IUnknown = store.cast().ok()?;
        let mut context: Option<ITfContext> = None;
        let mut textstore_cookie = 0u32;
        // SAFETY: doc_mgr 有效；unknown 是实现了 ITextStoreACP 的 COM 对象。
        unsafe { doc_mgr.CreateContext(0, 0, &unknown, &mut context, &mut textstore_cookie) }
            .ok()?;
        let context = context?;
        let tf_source: ITfSource = context.cast().ok()?;
        // SAFETY: context 支持 ITfSource；unk 同时实现 ITfContextOwnerCompositionSink。
        let sink_cookie =
            unsafe { tf_source.AdviseSink(&ITfContextOwnerCompositionSink::IID, &unknown) }.ok()?;
        // SAFETY: context 刚创建且尚未推入 document manager 栈。
        if unsafe { doc_mgr.Push(&context) }.is_err() {
            // SAFETY: 撤销刚才成功登记的 sink；忽略错误以满足清理路径。
            let _ = unsafe { tf_source.UnadviseSink(sink_cookie) };
            return None;
        }
        self.sources.insert(
            key,
            TsfSource {
                doc_mgr,
                context,
                sink_cookie,
                shared: shared.clone(),
                active: false,
            },
        );
        Some(shared)
    }
}

impl Drop for TsfSession {
    fn drop(&mut self) {
        let keys: Vec<SourceKey> = self.sources.keys().copied().collect();
        for key in keys {
            let Some(source) = self.sources.remove(&key) else {
                continue;
            };
            let _ = cancel_document_for_focus_change(&source.shared);
            terminate_all_compositions(&source.context);
            finish_suppressed_cancel(&source.shared);
            if let Ok(tf_source) = source.context.cast::<ITfSource>() {
                // SAFETY: cookie 来自本 context 的 AdviseSink。
                let _ = unsafe { tf_source.UnadviseSink(source.sink_cookie) };
            }
            // SAFETY: 只弹出本会话推入的 context。
            let _ = unsafe { source.doc_mgr.Pop(TF_POPF_ALL) };
        }
        self.display_attribute_mgr.take();
        self.category_mgr.take();
        if let Some(thread_mgr) = self.thread_mgr.take() {
            // SAFETY: 释放本线程激活的 TSF 管理器。
            unsafe {
                let _ = thread_mgr.SetFocus(None::<&ITfDocumentMgr>);
                let _ = thread_mgr.Deactivate();
            }
        }
        self.release_com();
    }
}

thread_local! {
    static TSF_SESSION: RefCell<TsfSession> = RefCell::new(TsfSession::default());
}

fn with_session<R>(f: impl FnOnce(&mut TsfSession) -> R) -> Option<R> {
    TSF_SESSION.with(|cell| {
        cell.try_borrow_mut()
            .ok()
            .map(|mut session| f(&mut session))
    })
}

fn ensure_source(key: SourceKey) -> Option<Rc<RefCell<TsfShared>>> {
    with_session(|session| session.ensure_source(key)).flatten()
}

fn metadata_handles(key: SourceKey) -> Option<TsfMetadataHandles> {
    with_session(|session| session.metadata_handles(key)).flatten()
}

fn read_current_composition_metadata(
    shared: &Rc<RefCell<TsfShared>>,
    target_range: &ITfRange,
) -> TsfCompositionMetadata {
    let key = match shared.try_borrow() {
        Ok(state) => SourceKey {
            owner: state.owner,
            source: state.source,
        },
        Err(_) => return TsfCompositionMetadata::default(),
    };
    let Some(handles) = metadata_handles(key) else {
        return TsfCompositionMetadata::default();
    };
    request_composition_metadata(
        &handles.context,
        handles.client_id,
        target_range,
        &handles.category_mgr,
        &handles.display_attribute_mgr,
    )
}

fn activate_source(key: SourceKey) {
    let Some((thread_mgr, control, already, previous)) = with_session(|session| {
        let thread_mgr = session.thread_mgr.as_ref()?.clone();
        let control = session.source_control(key)?;
        let already = session.active == Some(key)
            && session
                .sources
                .get(&key)
                .is_some_and(|source| source.active);
        if already {
            return Some((thread_mgr, control, true, None));
        }
        let previous = session
            .active
            .filter(|previous_key| *previous_key != key)
            .and_then(|previous_key| {
                session
                    .source_control(previous_key)
                    .map(|previous_control| (previous_key, previous_control))
            });
        if let Some((previous_key, _)) = previous.as_ref() {
            if let Some(source) = session.sources.get_mut(previous_key) {
                source.active = false;
            }
        }
        if let Some(source) = session.sources.get_mut(&key) {
            source.active = true;
        }
        session.active = Some(key);
        Some((thread_mgr, control, false, previous))
    })
    .flatten() else {
        return;
    };
    if already {
        return;
    }
    if let Some((previous_key, _)) = previous {
        // SAFETY: 切换 TSF 焦点前先解除旧窗口关联。
        unsafe {
            let _ = thread_mgr.SetFocus(None::<&ITfDocumentMgr>);
            let _ =
                thread_mgr.AssociateFocus(tsf_hwnd(previous_key.source), None::<&ITfDocumentMgr>);
        }
    }
    // SAFETY: thread_mgr/control 有效且都在 UI 线程上。
    let _ = unsafe { thread_mgr.AssociateFocus(tsf_hwnd(key.source), &control.doc_mgr) };
    if unsafe { thread_mgr.SetFocus(&control.doc_mgr) }.is_err() {
        let _ = with_session(|session| {
            if let Some(source) = session.sources.get_mut(&key) {
                source.active = false;
            }
            if session.active == Some(key) {
                session.active = None;
            }
        });
    }
}

fn deactivate_focus_if_active(key: SourceKey) {
    let Some((thread_mgr, was_active)) = with_session(|session| {
        let source = session.sources.get(&key)?;
        let was_active = source.active || session.active == Some(key);
        let thread_mgr = session.thread_mgr.clone();
        if let Some(source) = session.sources.get_mut(&key) {
            source.active = false;
        }
        if session.active == Some(key) {
            session.active = None;
        }
        Some((thread_mgr, was_active))
    })
    .flatten() else {
        return;
    };
    if !was_active {
        return;
    }
    if let Some(thread_mgr) = thread_mgr {
        // SAFETY: 解除当前来源的 TSF 键盘焦点与窗口关联，回退 IMM32。
        unsafe {
            let _ = thread_mgr.SetFocus(None::<&ITfDocumentMgr>);
            let _ = thread_mgr.AssociateFocus(tsf_hwnd(key.source), None::<&ITfDocumentMgr>);
        }
    }
}

fn clear_source_focus(
    key: SourceKey,
    thread_mgr: Option<&ITfThreadMgr>,
    control: &SourceControl,
    was_active: bool,
) -> bool {
    let had_preedit = cancel_document_for_focus_change(&control.shared);
    terminate_all_compositions(&control.context);
    finish_suppressed_cancel(&control.shared);
    if was_active {
        if let Some(thread_mgr) = thread_mgr {
            // SAFETY: 来源失焦/销毁时解除 TSF 焦点与关联。
            unsafe {
                let _ = thread_mgr.SetFocus(None::<&ITfDocumentMgr>);
                let _ = thread_mgr.AssociateFocus(tsf_hwnd(key.source), None::<&ITfDocumentMgr>);
            }
        }
    }
    had_preedit
}

/// 该 (owner, source) 当前是否由 TSF 文本存储接管。
///
/// 只有已激活且仍有有效文档/组合/在途替换的来源才返回 `true`；密码框、
/// 非文本控件释放 TSF 后返回 `false`，让 `WM_IME_*` 回到 IMM32 路径。
pub(crate) fn source_is_owned(owner: isize, source: isize) -> bool {
    let key = SourceKey { owner, source };
    with_session(|session| {
        let Some(entry) = session.sources.get(&key) else {
            return false;
        };
        if !entry.active {
            return false;
        }
        entry
            .shared
            .try_borrow()
            .is_ok_and(|state| state.doc.wants_focus() || state.doc.is_composing())
    })
    .unwrap_or(false)
}

/// TSF 写入的选区回传请求，已绑定宿主焦点与快照修订号。
pub(crate) struct TsfSelectionSync {
    pub(crate) focus_id: Option<String>,
    pub(crate) revision: TextStoreRevision,
    pub(crate) anchor: usize,
    pub(crate) focus: usize,
}

/// 取出并校验当前旧 TSF 来源的待同步选区。
///
/// 世代失配时直接丢弃，绝不把旧来源的选区套到新焦点控件上。
pub(crate) fn take_pending_selection(
    owner: isize,
    source: isize,
    epoch: u64,
) -> Option<TsfSelectionSync> {
    let key = SourceKey { owner, source };
    let shared =
        with_session(|session| session.sources.get(&key).map(|entry| entry.shared.clone()))
            .flatten()?;
    let mut state = shared.try_borrow_mut().ok()?;
    let pending = state.pending_selection.take()?;
    if pending.request.epoch != epoch {
        return None;
    }
    Some(TsfSelectionSync {
        focus_id: pending.focus_id,
        revision: pending.request.revision,
        anchor: pending.request.anchor,
        focus: pending.request.focus,
    })
}

/// 当前来源失焦（窗口级 `WM_KILLFOCUS` 或弹层失焦/来源重绑）。
///
/// 返回该来源在取消前是否持有活动预编辑；调用方决定是否向当前 owner 世代
/// 补发空预编辑，避免跨来源失焦误清新焦点。
pub(crate) fn deactivate_source(owner: isize, source: isize) -> bool {
    let key = SourceKey { owner, source };
    let Some((thread_mgr, control, was_active)) = with_session(|session| {
        let control = session.source_control(key)?;
        let was_active = session.sources.get(&key).is_some_and(|entry| entry.active);
        if let Some(entry) = session.sources.get_mut(&key) {
            entry.active = false;
        }
        if session.active == Some(key) {
            session.active = None;
        }
        let thread_mgr = session.thread_mgr.clone();
        Some((thread_mgr, control, was_active))
    })
    .flatten() else {
        return false;
    };
    clear_source_focus(key, thread_mgr.as_ref(), &control, was_active)
}

/// 当前 owner 的所有 TSF 来源失焦（例如 Win32 焦点已不在本窗口任何表面上）。
pub(crate) fn deactivate_owner(owner: isize) {
    let entries = with_session(|session| {
        let thread_mgr = session.thread_mgr.clone();
        let keys: Vec<SourceKey> = session
            .sources
            .keys()
            .copied()
            .filter(|key| key.owner == owner)
            .collect();
        let mut out = Vec::new();
        for key in keys {
            let was_active = session.sources.get(&key).is_some_and(|entry| entry.active);
            if let Some(entry) = session.sources.get_mut(&key) {
                entry.active = false;
            }
            if session.active == Some(key) {
                session.active = None;
            }
            if let Some(control) = session.source_control(key) {
                out.push((key, thread_mgr.clone(), control, was_active));
            }
        }
        out
    })
    .unwrap_or_default();
    for (key, thread_mgr, control, was_active) in entries {
        let had_preedit = clear_source_focus(key, thread_mgr.as_ref(), &control, was_active);
        if had_preedit {
            push_empty_preedit_if_current(owner, key.source);
        }
    }
}

/// 原生弹层关闭/销毁：解除并释放该来源的 TSF context。
pub(crate) fn destroy_source(owner: isize, source: isize) {
    let key = SourceKey { owner, source };
    let Some((thread_mgr, was_active, removed)) = with_session(|session| {
        let was_active = session.active == Some(key)
            || session.sources.get(&key).is_some_and(|entry| entry.active);
        if session.active == Some(key) {
            session.active = None;
        }
        let removed = session.sources.remove(&key);
        let thread_mgr = session.thread_mgr.clone();
        Some((thread_mgr, was_active, removed))
    })
    .flatten() else {
        return;
    };
    let Some(source_entry) = removed else {
        return;
    };
    let control = SourceControl::from_source(&source_entry);
    let had_preedit = clear_source_focus(key, thread_mgr.as_ref(), &control, was_active);
    if had_preedit {
        push_empty_preedit_if_current(owner, key.source);
    }
    if let Ok(tf_source) = source_entry.context.cast::<ITfSource>() {
        // SAFETY: cookie 来自本 context 的 AdviseSink。
        let _ = unsafe { tf_source.UnadviseSink(source_entry.sink_cookie) };
    }
    // SAFETY: 只弹出本会话为这个来源推入的 context。
    let _ = unsafe { source_entry.doc_mgr.Pop(TF_POPF_ALL) };
}

/// 主窗口销毁：释放该 owner 名下的全部 TSF 来源。
pub(crate) fn destroy_owner(owner: isize) {
    let entries = with_session(|session| {
        let thread_mgr = session.thread_mgr.clone();
        let keys: Vec<SourceKey> = session
            .sources
            .keys()
            .copied()
            .filter(|key| key.owner == owner)
            .collect();
        let mut out = Vec::new();
        for key in keys {
            let was_active = session.active == Some(key)
                || session.sources.get(&key).is_some_and(|entry| entry.active);
            if session.active == Some(key) {
                session.active = None;
            }
            if let Some(entry) = session.sources.remove(&key) {
                out.push((key, thread_mgr.clone(), was_active, entry));
            }
        }
        out
    })
    .unwrap_or_default();
    for (key, thread_mgr, was_active, source_entry) in entries {
        let control = SourceControl::from_source(&source_entry);
        let had_preedit = clear_source_focus(key, thread_mgr.as_ref(), &control, was_active);
        if had_preedit {
            push_empty_preedit_if_current(owner, key.source);
        }
        if let Ok(tf_source) = source_entry.context.cast::<ITfSource>() {
            // SAFETY: cookie 来自本 context 的 AdviseSink。
            let _ = unsafe { tf_source.UnadviseSink(source_entry.sink_cookie) };
        }
        // SAFETY: 只弹出本会话为这个来源推入的 context。
        let _ = unsafe { source_entry.doc_mgr.Pop(TF_POPF_ALL) };
    }
}

/// 框架内部焦点切换：丢弃未提交组合，避免把旧预编辑串提交进新焦点控件。
///
/// 目标来源只取消当前组合与在途替换，保留它是否激活由随后的
/// [`sync_document`] 根据新焦点快照决定；同一 owner 的其他来源则按失焦处理，
/// 彻底清空并解除 TSF 焦点。这样主窗口与原生弹层之间切换焦点时，不会让
/// 非目标弹层继续持有 TSF document manager。
pub(crate) fn prepare_focus_change(owner: isize, target_source: isize) {
    let target_key = SourceKey {
        owner,
        source: target_source,
    };
    let (thread_mgr, target_control, other_sources) = with_session(|session| {
        let thread_mgr = session.thread_mgr.clone();
        let keys: Vec<SourceKey> = session
            .sources
            .keys()
            .copied()
            .filter(|key| key.owner == owner && *key != target_key)
            .collect();
        let target_control = session.source_control(target_key);
        let mut other_sources = Vec::new();
        for key in keys {
            let was_active = session.active == Some(key)
                || session.sources.get(&key).is_some_and(|entry| entry.active);
            if let Some(entry) = session.sources.get_mut(&key) {
                entry.active = false;
            }
            if session.active == Some(key) {
                session.active = None;
            }
            if let Some(control) = session.source_control(key) {
                other_sources.push((key, control, was_active));
            }
        }
        (thread_mgr, target_control, other_sources)
    })
    .unwrap_or_default();

    if let Some(control) = target_control {
        // 内部切焦调用方会紧接着推进窗口 epoch 并同步新焦点快照；这里只负责
        // 取消系统组合，不补发会立刻过期、且可能落到新控件上的空预编辑。
        let _had_preedit = cancel_document_for_focus_change(&control.shared);
        terminate_all_compositions(&control.context);
        finish_suppressed_cancel(&control.shared);
    }
    for (key, control, was_active) in other_sources {
        let _had_preedit = clear_source_focus(key, thread_mgr.as_ref(), &control, was_active);
    }
}

/// 每个 runtime 帧边界与事件边界同步一次文档状态与几何。
pub(crate) struct TsfSyncRequest<'a> {
    pub(crate) owner: isize,
    pub(crate) source: isize,
    pub(crate) epoch: u64,
    pub(crate) focus_id: Option<&'a str>,
    pub(crate) snapshot: Option<TextStoreSnapshot>,
    pub(crate) caret_rect: Option<Rect>,
    pub(crate) screen_ext: Option<Rect>,
    pub(crate) begin_frame: bool,
}

/// 把最新快照/几何写入 TSF 文档；`begin_frame` 为真时推进帧并广播 effect。
///
/// 事件边界（`begin_frame == false`）只同步快照与几何：它让已应用的 Replace
/// 在 `after_frame` 的过期逻辑之前清掉 in-flight，但不 flush/不通知 sink，
/// 避免 TSF 重入产生的新 Replace 被同一帧的 `begin_frame` 误判过期。
pub(crate) fn sync_document(request: TsfSyncRequest<'_>) {
    let key = SourceKey {
        owner: request.owner,
        source: request.source,
    };
    let exists = with_session(|session| session.sources.contains_key(&key)).unwrap_or(false);
    if !exists && request.snapshot.is_none() {
        return;
    }
    let Some(shared) = ensure_source(key) else {
        return;
    };
    let geometry = TsfGeometry {
        caret_rect: request.caret_rect,
        screen_ext: request.screen_ext,
    };
    let (effects, epoch, sink, mask, should_activate) = {
        let Ok(mut state) = shared.try_borrow_mut() else {
            return;
        };
        if state.focus_id.as_deref() != request.focus_id {
            state.focus_id = request.focus_id.map(str::to_owned);
            state.pending_selection = None;
        }
        if request.begin_frame {
            state.doc.begin_frame();
        }
        state.doc.sync_snapshot(request.epoch, request.snapshot);
        state.doc.set_geometry(geometry);
        let should_activate =
            state.doc.is_editable() || state.doc.wants_focus() || state.doc.is_composing();
        if request.begin_frame {
            if state.suppress_publish || state.in_lock > 0 {
                (Vec::new(), 0, None, 0, should_activate)
            } else {
                state.doc.flush();
                let effects = state.doc.drain_effects();
                let epoch = state.doc.epoch();
                let sink = state.sink.clone();
                let mask = state.sink_mask;
                (effects, epoch, sink, mask, should_activate)
            }
        } else {
            (Vec::new(), 0, None, 0, should_activate)
        }
    };
    if should_activate {
        activate_source(key);
    } else {
        deactivate_focus_if_active(key);
    }
    if request.begin_frame {
        publish_effects(request.owner, effects, epoch, sink, mask);
    }
}

fn release_tf_range(
    composition: &ITfCompositionView,
    new_range: WinRef<ITfRange>,
) -> Option<(i32, i32)> {
    if let Some(range) = new_range.as_ref() {
        if let Some(extent) = read_extent(range) {
            return Some(extent);
        }
    }
    composition_extent(composition)
}

impl ITextStoreACP_Impl for TsfComStore_Impl {
    fn AdviseSink(
        &self,
        riid: *const windows::core::GUID,
        punk: WinRef<IUnknown>,
        dwmask: u32,
    ) -> WinResult<()> {
        if riid.is_null() {
            return Err(WinError::from_hresult(E_POINTER));
        }
        // SAFETY: riid 非空，来自调用方。
        if unsafe { *riid } != <ITextStoreACPSink as Interface>::IID {
            return Err(WinError::from_hresult(TS_E_NOINTERFACE));
        }
        let unknown = punk.ok()?;
        let sink: ITextStoreACPSink = unknown
            .cast()
            .map_err(|_| WinError::from_hresult(TS_E_NOINTERFACE))?;
        let identity = unknown.as_raw() as isize;
        let mut state = borrow_shared(&self.shared)?;
        if let Some(existing) = state.sink.as_ref() {
            if state.sink_identity != identity {
                return Err(WinError::from_hresult(CONNECT_E_ADVISELIMIT));
            }
            if Interface::as_raw(existing) != Interface::as_raw(&sink) {
                state.sink = Some(sink);
            }
        } else {
            state.sink = Some(sink);
        }
        state.sink_identity = identity;
        state.sink_mask = dwmask;
        Ok(())
    }

    fn UnadviseSink(&self, punk: WinRef<IUnknown>) -> WinResult<()> {
        let Some(unknown) = punk.as_ref() else {
            return Err(WinError::from_hresult(CONNECT_E_NOCONNECTION));
        };
        let identity = unknown.as_raw() as isize;
        let mut state = borrow_shared(&self.shared)?;
        if state.sink.is_none() || state.sink_identity != identity {
            return Err(WinError::from_hresult(CONNECT_E_NOCONNECTION));
        }
        state.sink = None;
        state.sink_identity = 0;
        state.sink_mask = 0;
        Ok(())
    }

    fn RequestLock(&self, dwlockflags: u32) -> WinResult<HRESULT> {
        let shared = self.shared.clone();
        let mut sink = {
            let state = borrow_shared_ref(&shared)?;
            state
                .sink
                .clone()
                .ok_or_else(|| WinError::from_hresult(TS_E_NOSERVICE))?
        };
        let decision = {
            let mut state = borrow_shared(&shared)?;
            state.doc.request_lock(dwlockflags).map_err(store_error)?
        };
        match decision {
            LockRequestDecision::SynchronousRejected => Ok(TS_E_SYNCHRONOUS),
            LockRequestDecision::QueuedAsync => Ok(TS_S_ASYNC),
            LockRequestDecision::GrantNow { flags } => {
                let mut next_flags = Some(flags);
                let mut session_hr = S_OK;
                let mut first = true;
                while let Some(flags) = next_flags {
                    {
                        let mut state = borrow_shared(&shared)?;
                        state.in_lock = state.in_lock.saturating_add(1);
                    }
                    // SAFETY: sink 是本 store 已 advise 的 sink；直接走 vtable
                    // 保留 OnLockGranted 的原始 HRESULT（例如 TS_E_SYNCHRONOUS）。
                    let hr = unsafe {
                        (Interface::vtable(&sink).OnLockGranted)(
                            Interface::as_raw(&sink),
                            TEXT_STORE_LOCK_FLAGS(flags),
                        )
                    };
                    {
                        let mut state = borrow_shared(&shared)?;
                        state.in_lock = state.in_lock.saturating_sub(1);
                    }
                    if first {
                        session_hr = hr;
                        first = false;
                    }
                    let next = {
                        let mut state = borrow_shared(&shared)?;
                        state.doc.finish_lock()
                    };
                    flush_and_publish(&shared);
                    next_flags = next;
                    if next_flags.is_some() {
                        let current = {
                            let state = borrow_shared_ref(&shared)?;
                            state.sink.clone()
                        };
                        match current {
                            Some(current) => sink = current,
                            None => {
                                let mut state = borrow_shared(&shared)?;
                                while state.doc.finish_lock().is_some() {}
                                break;
                            }
                        }
                    }
                }
                Ok(session_hr)
            }
        }
    }

    fn GetStatus(&self) -> WinResult<TS_STATUS> {
        let state = borrow_shared_ref(&self.shared)?;
        Ok(TS_STATUS {
            dwDynamicFlags: if state.doc.is_editable() {
                0
            } else {
                TS_SD_READONLY
            },
            dwStaticFlags: TS_SS_NOHIDDENTEXT,
        })
    }

    fn QueryInsert(
        &self,
        acpteststart: i32,
        acptestend: i32,
        cch: u32,
        pacpresultstart: *mut i32,
        pacpresultend: *mut i32,
    ) -> WinResult<()> {
        if pacpresultstart.is_null() || pacpresultend.is_null() {
            return Err(WinError::from_hresult(E_POINTER));
        }
        let (start, end) = {
            let state = borrow_shared_ref(&self.shared)?;
            state
                .doc
                .query_insert(acpteststart, acptestend, cch)
                .map_err(store_error)?
        };
        // SAFETY: 两个 out 指针已在上面判空。
        unsafe {
            pacpresultstart.write(start);
            pacpresultend.write(end);
        }
        Ok(())
    }

    fn GetSelection(
        &self,
        ulindex: u32,
        ulcount: u32,
        pselection: *mut TS_SELECTION_ACP,
        pcfetched: *mut u32,
    ) -> WinResult<()> {
        let selection = {
            let state = borrow_shared_ref(&self.shared)?;
            state.doc.current_selection().map_err(store_error)?
        };
        if ulcount == 0 || (ulindex != 0 && ulindex != TS_DEFAULT_SELECTION) {
            if !pcfetched.is_null() {
                // SAFETY: pcfetched 非空。
                unsafe { pcfetched.write(0) };
            }
            return Ok(());
        }
        if pselection.is_null() {
            return Err(WinError::from_hresult(E_POINTER));
        }
        let value = TS_SELECTION_ACP {
            acpStart: selection.start,
            acpEnd: selection.end,
            style: TS_SELECTIONSTYLE {
                ase: active_end_to_tsf(selection.active_end),
                fInterimChar: BOOL(0),
            },
        };
        // SAFETY: pselection 已判空；调用方声明的缓冲区至少容纳一项。
        unsafe { pselection.write(value) };
        if !pcfetched.is_null() {
            // SAFETY: pcfetched 非空。
            unsafe { pcfetched.write(1) };
        }
        Ok(())
    }

    fn SetSelection(&self, ulcount: u32, pselection: *const TS_SELECTION_ACP) -> WinResult<()> {
        if ulcount == 0 {
            return Err(WinError::from_hresult(TS_E_NOSELECTION));
        }
        if pselection.is_null() {
            return Err(WinError::from_hresult(E_POINTER));
        }
        let len = usize::try_from(ulcount).map_err(|_| WinError::from_hresult(E_INVALIDARG))?;
        // SAFETY: 调用方声明 pselection 指向 ulcount 项。
        let raw = unsafe { std::slice::from_raw_parts(pselection, len) };
        let mut selections = Vec::with_capacity(len);
        for item in raw {
            if item.style.fInterimChar.0 != 0 {
                return Err(WinError::from_hresult(E_INVALIDARG));
            }
            let Some(active_end) = active_end_from_tsf(item.style.ase) else {
                return Err(WinError::from_hresult(E_INVALIDARG));
            };
            selections.push(SelectionAcp {
                start: item.acpStart,
                end: item.acpEnd,
                active_end,
            });
        }
        {
            let mut state = borrow_shared(&self.shared)?;
            let sync = state.doc.set_selection(&selections).map_err(store_error)?;
            let focus_id = state.focus_id.clone();
            state.pending_selection =
                sync.map(|request| PendingSelectionSync { focus_id, request });
        }
        finish_mutation(&self.shared);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn GetText(
        &self,
        acpstart: i32,
        acpend: i32,
        pchplain: PWSTR,
        cchplainreq: u32,
        pcchplainret: *mut u32,
        prgruninfo: *mut TS_RUNINFO,
        cruninforeq: u32,
        pcruninforet: *mut u32,
        pacpnext: *mut i32,
    ) -> WinResult<()> {
        if cchplainreq > 0 && pchplain.is_null() {
            return Err(WinError::from_hresult(E_POINTER));
        }
        if cruninforeq > 0 && prgruninfo.is_null() {
            return Err(WinError::from_hresult(E_POINTER));
        }
        let slice = {
            let state = borrow_shared_ref(&self.shared)?;
            state
                .doc
                .get_text(acpstart, acpend, cchplainreq, cruninforeq)
                .map_err(store_error)?
        };
        if !pchplain.is_null() && !slice.text.is_empty() {
            // SAFETY: 上层已保证 cchplainreq > 0 且缓冲区可写；slice.text
            // 长度不超过 cchplainreq。
            unsafe {
                std::ptr::copy_nonoverlapping(slice.text.as_ptr(), pchplain.0, slice.text.len());
            }
        }
        if !pcchplainret.is_null() {
            // SAFETY: 非空 out 指针。
            unsafe { pcchplainret.write(slice.text.len() as u32) };
        }
        let run_count = slice.run_count.min(cruninforeq);
        if run_count > 0 && !prgruninfo.is_null() {
            // SAFETY: cruninforeq > 0 时 prgruninfo 非空（已检查）。
            unsafe {
                prgruninfo.write(TS_RUNINFO {
                    uCount: slice.text.len() as u32,
                    r#type: TS_RT_PLAIN,
                })
            };
        }
        if !pcruninforet.is_null() {
            // SAFETY: 非空 out 指针。
            unsafe { pcruninforet.write(run_count) };
        }
        if !pacpnext.is_null() {
            // SAFETY: 非空 out 指针。
            unsafe { pacpnext.write(slice.next) };
        }
        Ok(())
    }

    fn SetText(
        &self,
        dwflags: u32,
        acpstart: i32,
        acpend: i32,
        pchtext: &PCWSTR,
        cch: u32,
    ) -> WinResult<TS_TEXTCHANGE> {
        let units = read_pcwstr(pchtext, cch)?;
        let change = {
            let mut state = borrow_shared(&self.shared)?;
            state
                .doc
                .set_text(dwflags, acpstart, acpend, &units)
                .map_err(store_error)?
        };
        finish_mutation(&self.shared);
        Ok(TS_TEXTCHANGE {
            acpStart: change.start,
            acpOldEnd: change.old_end,
            acpNewEnd: change.new_end,
        })
    }

    fn GetFormattedText(&self, _acpstart: i32, _acpend: i32) -> WinResult<IDataObject> {
        Err(WinError::from_hresult(E_NOTIMPL))
    }

    fn GetEmbedded(
        &self,
        _acppos: i32,
        _rguidservice: *const windows::core::GUID,
        _riid: *const windows::core::GUID,
    ) -> WinResult<IUnknown> {
        Err(WinError::from_hresult(E_NOTIMPL))
    }

    fn QueryInsertEmbedded(
        &self,
        _pguidservice: *const windows::core::GUID,
        _pformatetc: *const windows::Win32::System::Com::FORMATETC,
    ) -> WinResult<BOOL> {
        Ok(BOOL(0))
    }

    fn InsertEmbedded(
        &self,
        _dwflags: u32,
        _acpstart: i32,
        _acpend: i32,
        _pdataobject: WinRef<IDataObject>,
    ) -> WinResult<TS_TEXTCHANGE> {
        Err(WinError::from_hresult(TS_E_FORMAT))
    }

    fn InsertTextAtSelection(
        &self,
        dwflags: u32,
        pchtext: &PCWSTR,
        cch: u32,
        pacpstart: *mut i32,
        pacpend: *mut i32,
        pchange: *mut TS_TEXTCHANGE,
    ) -> WinResult<()> {
        const TS_IAS_NOQUERY: u32 = 0x0001;
        const TS_IAS_QUERYONLY: u32 = 0x0002;
        let units = read_pcwstr(pchtext, cch)?;
        let result = {
            let mut state = borrow_shared(&self.shared)?;
            state
                .doc
                .insert_text_at_selection(dwflags, &units)
                .map_err(store_error)?
        };
        let no_query = dwflags & TS_IAS_NOQUERY != 0;
        let query_only = dwflags & TS_IAS_QUERYONLY != 0;
        if !no_query {
            if !pacpstart.is_null() {
                // SAFETY: 非空 out 指针。
                unsafe { pacpstart.write(result.start) };
            }
            if !pacpend.is_null() {
                // SAFETY: 非空 out 指针。
                unsafe { pacpend.write(result.end) };
            }
            if !query_only {
                if let Some(change) = result.change {
                    if !pchange.is_null() {
                        // SAFETY: 非空 out 指针。
                        unsafe {
                            pchange.write(TS_TEXTCHANGE {
                                acpStart: change.start,
                                acpOldEnd: change.old_end,
                                acpNewEnd: change.new_end,
                            })
                        };
                    }
                }
            }
        }
        finish_mutation(&self.shared);
        Ok(())
    }

    fn InsertEmbeddedAtSelection(
        &self,
        _dwflags: u32,
        _pdataobject: WinRef<IDataObject>,
        _pacpstart: *mut i32,
        _pacpend: *mut i32,
        _pchange: *mut TS_TEXTCHANGE,
    ) -> WinResult<()> {
        Err(WinError::from_hresult(TS_E_FORMAT))
    }

    fn RequestSupportedAttrs(
        &self,
        _dwflags: u32,
        _cfilterattrs: u32,
        _pafilterattrs: *const windows::core::GUID,
    ) -> WinResult<()> {
        Ok(())
    }

    fn RequestAttrsAtPosition(
        &self,
        _acppos: i32,
        _cfilterattrs: u32,
        _pafilterattrs: *const windows::core::GUID,
        _dwflags: u32,
    ) -> WinResult<()> {
        Ok(())
    }

    fn RequestAttrsTransitioningAtPosition(
        &self,
        _acppos: i32,
        _cfilterattrs: u32,
        _pafilterattrs: *const windows::core::GUID,
        _dwflags: u32,
    ) -> WinResult<()> {
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn FindNextAttrTransition(
        &self,
        acpstart: i32,
        acphalt: i32,
        cfilterattrs: u32,
        pafilterattrs: *const windows::core::GUID,
        _dwflags: u32,
        pacpnext: *mut i32,
        pffound: *mut BOOL,
        plfoundoffset: *mut i32,
    ) -> WinResult<()> {
        if pacpnext.is_null() || pffound.is_null() || plfoundoffset.is_null() {
            return Err(WinError::from_hresult(E_POINTER));
        }
        if cfilterattrs > 0 && pafilterattrs.is_null() {
            return Err(WinError::from_hresult(E_INVALIDARG));
        }
        let end = {
            let state = borrow_shared_ref(&self.shared)?;
            state.doc.end_acp().map_err(store_error)?
        };
        if acpstart < 0 || acphalt < 0 || acpstart > end || acphalt > end {
            return Err(WinError::from_hresult(TS_E_INVALIDPOS));
        }
        // SAFETY: 三个 out 指针已判空。
        unsafe {
            pacpnext.write(acphalt);
            pffound.write(BOOL(0));
            plfoundoffset.write(-1);
        }
        Ok(())
    }

    fn RetrieveRequestedAttrs(
        &self,
        _ulcount: u32,
        _paattrvals: *mut TS_ATTRVAL,
        pcfetched: *mut u32,
    ) -> WinResult<()> {
        if !pcfetched.is_null() {
            // SAFETY: 非空 out 指针。
            unsafe { pcfetched.write(0) };
        }
        Ok(())
    }

    fn GetEndACP(&self) -> WinResult<i32> {
        let state = borrow_shared_ref(&self.shared)?;
        state.doc.end_acp().map_err(store_error)
    }

    fn GetActiveView(&self) -> WinResult<u32> {
        Ok(TSF_VIEW_COOKIE)
    }

    fn GetACPFromPoint(
        &self,
        _vcview: u32,
        ptscreen: *const POINT,
        _dwflags: u32,
    ) -> WinResult<i32> {
        if ptscreen.is_null() {
            return Err(WinError::from_hresult(E_POINTER));
        }
        // 没有逐字几何时不猜测字符偏移；TSF 可退回基于 GetTextExt 的定位。
        Err(WinError::from_hresult(TS_E_NOLAYOUT))
    }

    fn GetTextExt(
        &self,
        _vcview: u32,
        acpstart: i32,
        acpend: i32,
        prc: *mut RECT,
        pfclipped: *mut BOOL,
    ) -> WinResult<()> {
        if prc.is_null() || pfclipped.is_null() {
            return Err(WinError::from_hresult(E_POINTER));
        }
        let (rect, clipped) = {
            let state = borrow_shared_ref(&self.shared)?;
            state.doc.text_ext(acpstart, acpend).map_err(store_error)?
        };
        // SAFETY: 两个 out 指针已判空。
        unsafe {
            prc.write(rect_to_win(rect));
            pfclipped.write(BOOL(i32::from(clipped)));
        }
        Ok(())
    }

    fn GetScreenExt(&self, _vcview: u32) -> WinResult<RECT> {
        let state = borrow_shared_ref(&self.shared)?;
        Ok(rect_to_win(state.doc.screen_ext().map_err(store_error)?))
    }

    fn GetWnd(&self, _vcview: u32) -> WinResult<HWND> {
        let state = borrow_shared_ref(&self.shared)?;
        Ok(HWND(state.source as *mut c_void))
    }
}

impl ITfContextOwnerCompositionSink_Impl for TsfComStore_Impl {
    fn OnStartComposition(&self, pcomposition: WinRef<ITfCompositionView>) -> WinResult<BOOL> {
        let composition = pcomposition.ok()?;
        let Some(extent) = composition_extent(composition) else {
            return Ok(BOOL(0));
        };
        let accepted = {
            let mut state = borrow_shared(&self.shared)?;
            state.doc.on_start_composition(Some(extent))
        };
        if accepted {
            finish_mutation(&self.shared);
            Ok(BOOL(1))
        } else {
            Ok(BOOL(0))
        }
    }

    fn OnUpdateComposition(
        &self,
        pcomposition: WinRef<ITfCompositionView>,
        prangenew: WinRef<ITfRange>,
    ) -> WinResult<()> {
        let Some(composition) = pcomposition.as_ref() else {
            return Ok(());
        };
        let target_range = prangenew
            .as_ref()
            .cloned()
            .filter(|range| checked_extent(range).is_ok())
            .or_else(|| {
                unsafe { composition.GetRange() }
                    .ok()
                    .filter(|range| checked_extent(range).is_ok())
            });
        let extent = release_tf_range(composition, prangenew);
        let metadata = target_range
            .as_ref()
            .map(|range| read_current_composition_metadata(&self.shared, range))
            .unwrap_or_default();
        {
            let mut state = borrow_shared(&self.shared)?;
            let _ = state.doc.on_update_composition(extent, metadata);
        }
        finish_mutation(&self.shared);
        Ok(())
    }

    fn OnEndComposition(&self, _pcomposition: WinRef<ITfCompositionView>) -> WinResult<()> {
        {
            let mut state = borrow_shared(&self.shared)?;
            let _ = state.doc.on_end_composition();
        }
        finish_mutation(&self.shared);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tsf_state::{LOCK_READ, LOCK_READWRITE, LOCK_SYNC};
    use super::*;
    use windows::Win32::UI::TextServices::{
        ITextStoreACPSink_Impl, TsLayoutCode, TEXT_STORE_TEXT_CHANGE_FLAGS, TS_VCOOKIE_NUL,
    };
    use y901_ui::{DocumentSelection, TextStoreCapabilities};

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum FakeSinkEvent {
        TextChange {
            flags: u32,
            change: Option<(i32, i32, i32)>,
        },
        AttrsChange {
            start: i32,
            end: i32,
            attributes: Vec<windows::core::GUID>,
        },
        SelectionChange,
        LayoutChange {
            lcode: i32,
            view: u32,
        },
        StatusChange(u32),
        LockGranted(u32),
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    enum FakeLockAction {
        #[default]
        None,
        SetSelection {
            start: i32,
            end: i32,
        },
        SetMultipleSelection {
            start: i32,
            end: i32,
        },
        SetInterimSelection {
            start: i32,
            end: i32,
        },
        ReenterLocks,
        ChangeGeometry,
    }

    #[derive(Default)]
    struct FakeSinkState {
        events: Vec<FakeSinkEvent>,
        callback_store: Option<ITextStoreACP>,
        callback_shared: Option<Rc<RefCell<TsfShared>>>,
        lock_action: FakeLockAction,
        selection_results: Vec<Result<(), i32>>,
        selection_readback: Vec<(bool, u32, i32, i32, i32)>,
        reentrant_results: Vec<Result<i32, i32>>,
    }

    #[implement(ITextStoreACPSink, Agile = false)]
    struct FakeSink {
        state: Rc<RefCell<FakeSinkState>>,
    }

    impl ITextStoreACPSink_Impl for FakeSink_Impl {
        fn OnTextChange(
            &self,
            dwflags: TEXT_STORE_TEXT_CHANGE_FLAGS,
            pchange: *const TS_TEXTCHANGE,
        ) -> WinResult<()> {
            let change = if pchange.is_null() {
                None
            } else {
                // SAFETY: 非空指针由 TSF 调用方保证指向有效 TS_TEXTCHANGE。
                let value = unsafe { *pchange };
                Some((value.acpStart, value.acpOldEnd, value.acpNewEnd))
            };
            self.state
                .borrow_mut()
                .events
                .push(FakeSinkEvent::TextChange {
                    flags: dwflags.0,
                    change,
                });
            Ok(())
        }

        fn OnSelectionChange(&self) -> WinResult<()> {
            self.state
                .borrow_mut()
                .events
                .push(FakeSinkEvent::SelectionChange);
            Ok(())
        }

        fn OnLayoutChange(&self, lcode: TsLayoutCode, vcview: u32) -> WinResult<()> {
            self.state
                .borrow_mut()
                .events
                .push(FakeSinkEvent::LayoutChange {
                    lcode: lcode.0,
                    view: vcview,
                });
            Ok(())
        }

        fn OnStatusChange(&self, dwflags: u32) -> WinResult<()> {
            self.state
                .borrow_mut()
                .events
                .push(FakeSinkEvent::StatusChange(dwflags));
            Ok(())
        }

        fn OnAttrsChange(
            &self,
            acpstart: i32,
            acpend: i32,
            cattrs: u32,
            paattrs: *const windows::core::GUID,
        ) -> WinResult<()> {
            let attributes = if cattrs == 0 || paattrs.is_null() {
                Vec::new()
            } else {
                // SAFETY: cattrs > 0 且指针非空时由 TSF 提供长度对应的 GUID 数组。
                unsafe { std::slice::from_raw_parts(paattrs, cattrs as usize) }.to_vec()
            };
            self.state
                .borrow_mut()
                .events
                .push(FakeSinkEvent::AttrsChange {
                    start: acpstart,
                    end: acpend,
                    attributes,
                });
            Ok(())
        }

        fn OnLockGranted(&self, dwlockflags: TEXT_STORE_LOCK_FLAGS) -> WinResult<()> {
            let (action, store, shared) = {
                let mut state = self.state.borrow_mut();
                state.events.push(FakeSinkEvent::LockGranted(dwlockflags.0));
                let action = std::mem::take(&mut state.lock_action);
                (
                    action,
                    state.callback_store.clone(),
                    state.callback_shared.clone(),
                )
            };
            match action {
                FakeLockAction::None => {}
                FakeLockAction::ChangeGeometry => {
                    if let Some(shared) = shared {
                        shared.borrow_mut().doc.set_geometry(TsfGeometry {
                            caret_rect: Some(Rect::new(10.0, 20.0, 2.0, 18.0)),
                            screen_ext: None,
                        });
                    }
                }
                FakeLockAction::SetSelection { start, end } => {
                    let Some(store) = store else {
                        return Ok(());
                    };
                    let selection = TS_SELECTION_ACP {
                        acpStart: start,
                        acpEnd: end,
                        style: TS_SELECTIONSTYLE {
                            ase: TS_AE_END,
                            fInterimChar: BOOL(0),
                        },
                    };
                    // SAFETY: store 是本测试创建的有效 COM 对象，且当前处于
                    // RequestLock 授予的写锁回调内。
                    let result = unsafe { store.SetSelection(&[selection]) };
                    record_selection_result(&self.state, result);
                    let mut readback = [TS_SELECTION_ACP {
                        acpStart: -1,
                        acpEnd: -1,
                        style: TS_SELECTIONSTYLE {
                            ase: TS_AE_NONE,
                            fInterimChar: BOOL(0),
                        },
                    }];
                    let mut fetched = 0u32;
                    // SAFETY：同一个有效 store，当前写锁也满足读取要求。
                    let read = unsafe { store.GetSelection(0, &mut readback, &mut fetched) };
                    let mut state = self.state.borrow_mut();
                    state.selection_readback.push((
                        read.is_ok(),
                        fetched,
                        readback[0].acpStart,
                        readback[0].acpEnd,
                        readback[0].style.ase.0,
                    ));
                }
                FakeLockAction::SetMultipleSelection { start, end } => {
                    let Some(store) = store else {
                        return Ok(());
                    };
                    let selections = [
                        TS_SELECTION_ACP {
                            acpStart: start,
                            acpEnd: end,
                            style: TS_SELECTIONSTYLE {
                                ase: TS_AE_END,
                                fInterimChar: BOOL(0),
                            },
                        },
                        TS_SELECTION_ACP {
                            acpStart: start,
                            acpEnd: start,
                            style: TS_SELECTIONSTYLE {
                                ase: TS_AE_NONE,
                                fInterimChar: BOOL(0),
                            },
                        },
                    ];
                    // SAFETY: store 是本测试创建的有效 COM 对象，且当前处于
                    // RequestLock 授予的写锁回调内。
                    let result = unsafe { store.SetSelection(&selections) };
                    record_selection_result(&self.state, result);
                }
                FakeLockAction::SetInterimSelection { start, end } => {
                    let Some(store) = store else {
                        return Ok(());
                    };
                    let selection = TS_SELECTION_ACP {
                        acpStart: start,
                        acpEnd: end,
                        style: TS_SELECTIONSTYLE {
                            ase: TS_AE_END,
                            fInterimChar: BOOL(1),
                        },
                    };
                    // SAFETY: store 是本测试创建的有效 COM 对象，且当前处于
                    // RequestLock 授予的写锁回调内。
                    let result = unsafe { store.SetSelection(&[selection]) };
                    record_selection_result(&self.state, result);
                }
                FakeLockAction::ReenterLocks => {
                    let Some(store) = store else {
                        return Ok(());
                    };
                    // SAFETY：同一 store 当前正持有写锁；这里验证同步重入被拒绝、
                    // 异步请求被排队，而不是嵌套 grant。
                    let sync = unsafe { store.RequestLock(LOCK_READ | LOCK_SYNC) };
                    // SAFETY：同上，非同步重入必须返回 TS_S_ASYNC。
                    let queued = unsafe { store.RequestLock(LOCK_READ) };
                    let mut state = self.state.borrow_mut();
                    state
                        .reentrant_results
                        .push(sync.map(|hr| hr.0).map_err(|error| error.code().0));
                    state
                        .reentrant_results
                        .push(queued.map(|hr| hr.0).map_err(|error| error.code().0));
                }
            }
            Ok(())
        }

        fn OnStartEditTransaction(&self) -> WinResult<()> {
            Ok(())
        }

        fn OnEndEditTransaction(&self) -> WinResult<()> {
            Ok(())
        }
    }

    fn record_selection_result(state: &Rc<RefCell<FakeSinkState>>, result: WinResult<()>) {
        state
            .borrow_mut()
            .selection_results
            .push(result.map(|_| ()).map_err(|error| error.code().0));
    }

    fn fake_sink(state: FakeSinkState) -> (ITextStoreACPSink, Rc<RefCell<FakeSinkState>>) {
        let state = Rc::new(RefCell::new(state));
        let sink: ITextStoreACPSink = FakeSink {
            state: state.clone(),
        }
        .into();
        (sink, state)
    }

    fn test_snapshot(
        document: &str,
        revision: u64,
        selection: DocumentSelection,
    ) -> TextStoreSnapshot {
        TextStoreSnapshot::capture(
            TextStoreRevision::new(revision),
            document,
            0..document.len(),
            selection,
            true,
            false,
            TextStoreCapabilities::READ_ONLY_SURROUNDING
                .with_delete_surrounding_text(true)
                .with_caret_rect(true),
        )
        .expect("test snapshot must be valid")
    }

    fn com_store(
        document: &str,
        selection: DocumentSelection,
    ) -> (ITextStoreACP, Rc<RefCell<TsfShared>>) {
        let shared = Rc::new(RefCell::new(TsfShared::new(SourceKey {
            owner: 0x100,
            source: 0x100,
        })));
        {
            let mut state = shared.borrow_mut();
            state.focus_id = Some("editor".into());
            state
                .doc
                .sync_snapshot(19, Some(test_snapshot(document, 4, selection)));
            state.doc.flush();
            let _ = state.doc.drain_effects();
        }
        let store: ITextStoreACP = TsfComStore {
            shared: shared.clone(),
        }
        .into();
        (store, shared)
    }

    #[test]
    fn rect_conversion_uses_width_and_height() {
        let rect = rect_to_win(Rect::new(10.4, 20.6, 2.0, 18.0));
        assert_eq!(rect.left, 10);
        assert_eq!(rect.top, 21);
        assert_eq!(rect.right, 12);
        assert_eq!(rect.bottom, 39);
    }

    #[test]
    fn read_pcwstr_handles_empty_and_null() {
        let null = PCWSTR::null();
        assert_eq!(read_pcwstr(&null, 0).unwrap(), Vec::<u16>::new());
        assert!(read_pcwstr(&null, 2).is_err());
        let units = [b'a' as u16, b'b' as u16];
        let ptr = PCWSTR(units.as_ptr());
        assert_eq!(read_pcwstr(&ptr, 2).unwrap(), units);
    }

    #[test]
    fn publish_effects_emits_exact_callbacks_and_respects_sink_mask() {
        let effects = vec![
            TsfEffect::TextChange(super::super::tsf_state::TextChange {
                start: 2,
                old_end: 4,
                new_end: 5,
            }),
            TsfEffect::SelectionChange,
        ];
        let (sink, state) = fake_sink(FakeSinkState::default());
        publish_effects(
            0x100,
            effects.clone(),
            19,
            Some(sink),
            TS_AS_TEXT_CHANGE | TS_AS_SEL_CHANGE,
        );
        assert_eq!(
            state.borrow().events,
            vec![
                FakeSinkEvent::TextChange {
                    flags: TS_ST_NONE.0,
                    change: Some((2, 4, 5)),
                },
                FakeSinkEvent::SelectionChange,
            ]
        );

        let (sink, state) = fake_sink(FakeSinkState::default());
        publish_effects(0x100, effects.clone(), 19, Some(sink), TS_AS_SEL_CHANGE);
        assert_eq!(state.borrow().events, vec![FakeSinkEvent::SelectionChange]);

        let (sink, state) = fake_sink(FakeSinkState::default());
        publish_effects(0x100, effects, 19, Some(sink), 0);
        assert!(state.borrow().events.is_empty());
    }

    #[test]
    fn publish_effects_emits_layout_and_status_callbacks_with_mask() {
        let effects = vec![
            TsfEffect::LayoutChange,
            TsfEffect::StatusChange { read_only: true },
        ];
        assert_ne!(TSF_VIEW_COOKIE, TS_VCOOKIE_NUL);

        let (sink, state) = fake_sink(FakeSinkState::default());
        publish_effects(
            0x100,
            effects.clone(),
            19,
            Some(sink),
            TS_AS_LAYOUT_CHANGE | TS_AS_STATUS_CHANGE,
        );
        assert_eq!(
            state.borrow().events,
            vec![
                FakeSinkEvent::LayoutChange {
                    lcode: TS_LC_CHANGE.0,
                    view: TSF_VIEW_COOKIE,
                },
                FakeSinkEvent::StatusChange(TS_SD_READONLY),
            ]
        );

        let (sink, state) = fake_sink(FakeSinkState::default());
        publish_effects(0x100, effects.clone(), 19, Some(sink), TS_AS_LAYOUT_CHANGE);
        assert_eq!(
            state.borrow().events,
            vec![FakeSinkEvent::LayoutChange {
                lcode: TS_LC_CHANGE.0,
                view: TSF_VIEW_COOKIE,
            }]
        );

        let (sink, state) = fake_sink(FakeSinkState::default());
        publish_effects(0x100, effects, 19, Some(sink), TS_AS_STATUS_CHANGE);
        assert_eq!(
            state.borrow().events,
            vec![FakeSinkEvent::StatusChange(TS_SD_READONLY)]
        );

        let (sink, state) = fake_sink(FakeSinkState::default());
        publish_effects(
            0x100,
            vec![TsfEffect::StatusChange { read_only: false }],
            19,
            Some(sink),
            TS_AS_STATUS_CHANGE,
        );
        assert_eq!(state.borrow().events, vec![FakeSinkEvent::StatusChange(0)]);
    }

    #[test]
    fn publish_effects_emits_attribute_change_with_mask_and_guid() {
        let effects = vec![TsfEffect::AttrsChange { start: 2, end: 6 }];

        let (sink, state) = fake_sink(FakeSinkState::default());
        publish_effects(0x100, effects.clone(), 19, Some(sink), TS_AS_ATTR_CHANGE);
        assert_eq!(
            state.borrow().events,
            vec![FakeSinkEvent::AttrsChange {
                start: 2,
                end: 6,
                attributes: vec![GUID_PROP_ATTRIBUTE],
            }]
        );

        let (sink, state) = fake_sink(FakeSinkState::default());
        publish_effects(0x100, effects, 19, Some(sink), TS_AS_SEL_CHANGE);
        assert!(state.borrow().events.is_empty());
    }

    #[test]
    fn active_view_cookie_and_locked_geometry_notify_after_unlock() {
        let (store, shared) = com_store("abcd", DocumentSelection::new(0, 0));
        // SAFETY: store 是本测试创建的有效 COM 对象。
        let view = unsafe { store.GetActiveView() }.expect("active view");
        assert_eq!(view, TSF_VIEW_COOKIE);
        assert_ne!(view, TS_VCOOKIE_NUL);

        let (sink, sink_state) = fake_sink(FakeSinkState {
            lock_action: FakeLockAction::ChangeGeometry,
            callback_shared: Some(shared.clone()),
            ..FakeSinkState::default()
        });
        let unknown: IUnknown = sink.cast().expect("sink as IUnknown");
        // SAFETY：sink 与 store 都是本测试拥有的有效 COM 对象。
        unsafe {
            store
                .AdviseSink(
                    &ITextStoreACPSink::IID,
                    &unknown,
                    TS_AS_LAYOUT_CHANGE | TS_AS_STATUS_CHANGE,
                )
                .expect("advise fake sink");
        }

        // SAFETY：RequestLock 会同步回调 fake sink；回调仅更新几何，通知应在
        // in_lock 归零并由 finish_lock 释放后发出。
        let hr = unsafe { store.RequestLock(LOCK_READWRITE) }.expect("lock grant");
        assert_eq!(hr, S_OK);
        assert_eq!(
            sink_state.borrow().events,
            vec![
                FakeSinkEvent::LockGranted(LOCK_READWRITE),
                FakeSinkEvent::LayoutChange {
                    lcode: TS_LC_CHANGE.0,
                    view: TSF_VIEW_COOKIE,
                },
            ],
            "锁内几何变化必须在解锁后发布一次 OnLayoutChange"
        );

        shared.borrow_mut().doc.sync_snapshot(19, None);
        finish_mutation(&shared);
        assert_eq!(
            sink_state.borrow().events[2..],
            [FakeSinkEvent::StatusChange(TS_SD_READONLY)],
            "可编辑到只读转换必须发布 OnStatusChange"
        );
        shared.borrow_mut().doc.sync_snapshot(19, None);
        finish_mutation(&shared);
        assert_eq!(
            sink_state.borrow().events.len(),
            3,
            "状态未变化时不得重复通知"
        );

        // SAFETY：unknown 就是此前 advise 的同一 sink 身份。
        unsafe {
            store.UnadviseSink(&unknown).expect("unadvise fake sink");
        }
    }

    #[test]
    fn set_selection_rejects_multiple_and_interim_without_pending_sync() {
        let (store, shared) = com_store("abcd", DocumentSelection::new(0, 0));
        let (sink, sink_state) = fake_sink(FakeSinkState {
            lock_action: FakeLockAction::SetMultipleSelection { start: 1, end: 3 },
            callback_store: Some(store.clone()),
            ..FakeSinkState::default()
        });
        let unknown: IUnknown = sink.cast().expect("sink as IUnknown");
        // SAFETY：sink 与 store 都是本测试拥有的有效 COM 对象。
        unsafe {
            store
                .AdviseSink(&ITextStoreACPSink::IID, &unknown, TS_AS_SEL_CHANGE)
                .expect("advise fake sink");
        }

        // SAFETY：RequestLock 在写锁回调内调用 SetSelection；该实现只支持单选区。
        let hr = unsafe { store.RequestLock(LOCK_READWRITE) }.expect("lock grant");
        assert_eq!(hr, S_OK);
        {
            let state = sink_state.borrow();
            assert_eq!(
                state.events,
                vec![FakeSinkEvent::LockGranted(LOCK_READWRITE)]
            );
            assert_eq!(state.selection_results, vec![Err(E_INVALIDARG.0)]);
        }
        assert!(shared.borrow().pending_selection.is_none());

        sink_state.borrow_mut().lock_action =
            FakeLockAction::SetInterimSelection { start: 1, end: 3 };
        // SAFETY：同一有效 store，当前锁由 RequestLock 管理。
        let hr = unsafe { store.RequestLock(LOCK_READWRITE) }.expect("lock grant");
        assert_eq!(hr, S_OK);
        {
            let state = sink_state.borrow();
            assert_eq!(
                state.events,
                vec![
                    FakeSinkEvent::LockGranted(LOCK_READWRITE),
                    FakeSinkEvent::LockGranted(LOCK_READWRITE),
                ],
                "拒绝的选区不得触发 OnSelectionChange"
            );
            assert_eq!(
                state.selection_results,
                vec![Err(E_INVALIDARG.0), Err(E_INVALIDARG.0)],
                "多选区与 interim 选区都必须返回 E_INVALIDARG"
            );
        }
        assert!(
            shared.borrow().pending_selection.is_none(),
            "被拒绝的选区不得生成宿主同步请求"
        );

        // SAFETY：unknown 就是此前 advise 的同一 sink 身份。
        unsafe {
            store.UnadviseSink(&unknown).expect("unadvise fake sink");
        }
    }

    #[test]
    fn selection_only_snapshot_publishes_selection_change_without_text_change() {
        let (store, shared) = com_store("abcd", DocumentSelection::new(0, 0));
        let (sink, sink_state) = fake_sink(FakeSinkState::default());
        let unknown: IUnknown = sink.cast().expect("sink as IUnknown");
        // SAFETY：sink 与 store 都是本测试拥有的有效 COM 对象。
        unsafe {
            store
                .AdviseSink(
                    &ITextStoreACPSink::IID,
                    &unknown,
                    TS_AS_TEXT_CHANGE | TS_AS_SEL_CHANGE,
                )
                .expect("advise fake sink");
        }

        shared.borrow_mut().doc.sync_snapshot(
            19,
            Some(test_snapshot("abcd", 4, DocumentSelection::new(1, 3))),
        );
        finish_mutation(&shared);
        assert_eq!(
            sink_state.borrow().events,
            vec![FakeSinkEvent::SelectionChange],
            "仅选区变化不得发布 OnTextChange"
        );

        // SAFETY：unknown 就是此前 advise 的同一 sink 身份。
        unsafe {
            store.UnadviseSink(&unknown).expect("unadvise fake sink");
        }
    }

    #[test]
    fn request_lock_callback_can_set_selection_and_records_host_sync_request() {
        let (store, shared) = com_store("abcd", DocumentSelection::new(0, 0));
        let (sink, sink_state) = fake_sink(FakeSinkState {
            lock_action: FakeLockAction::SetSelection { start: 1, end: 3 },
            ..FakeSinkState::default()
        });
        let unknown: IUnknown = sink.cast().expect("sink as IUnknown");
        // SAFETY：sink 与 store 都是本测试拥有的有效 COM 对象。
        unsafe {
            store
                .AdviseSink(
                    &ITextStoreACPSink::IID,
                    &unknown,
                    TS_AS_TEXT_CHANGE | TS_AS_SEL_CHANGE,
                )
                .expect("advise fake sink");
        }
        sink_state.borrow_mut().callback_store = Some(store.clone());

        // SAFETY：RequestLock 会同步回调 fake sink；回调只访问同一 store。
        let hr = unsafe { store.RequestLock(LOCK_READWRITE) }.expect("lock grant");
        assert_eq!(hr, S_OK);

        let state = sink_state.borrow();
        assert_eq!(
            state.events,
            vec![FakeSinkEvent::LockGranted(LOCK_READWRITE)]
        );
        assert_eq!(state.selection_results, vec![Ok(())]);
        assert_eq!(
            state.selection_readback,
            vec![(true, 1, 1, 3, TS_AE_END.0)],
            "同一写锁回调内应能立即读出新选区"
        );
        drop(state);

        let shared = shared.borrow();
        let pending = shared
            .pending_selection
            .as_ref()
            .expect("SetSelection 应生成宿主同步请求");
        assert_eq!(pending.focus_id.as_deref(), Some("editor"));
        assert_eq!(pending.request.revision, TextStoreRevision::new(4));
        assert_eq!(pending.request.epoch, 19);
        assert_eq!((pending.request.anchor, pending.request.focus), (1, 3));
        drop(shared);

        sink_state.borrow_mut().callback_store = None;
        // SAFETY：unknown 就是此前 advise 的同一 sink 身份。
        unsafe {
            store.UnadviseSink(&unknown).expect("unadvise fake sink");
        }
    }

    #[test]
    fn request_lock_rejects_surrogate_interior_selection_from_sink() {
        let text = "a\u{1F600}b";
        let (store, shared) = com_store(text, DocumentSelection::new(0, 0));
        let (sink, sink_state) = fake_sink(FakeSinkState {
            lock_action: FakeLockAction::SetSelection { start: 2, end: 3 },
            ..FakeSinkState::default()
        });
        let unknown: IUnknown = sink.cast().expect("sink as IUnknown");
        // SAFETY：sink 与 store 都是本测试拥有的有效 COM 对象。
        unsafe {
            store
                .AdviseSink(
                    &ITextStoreACPSink::IID,
                    &unknown,
                    TS_AS_TEXT_CHANGE | TS_AS_SEL_CHANGE,
                )
                .expect("advise fake sink");
        }
        sink_state.borrow_mut().callback_store = Some(store.clone());

        // SAFETY：RequestLock 会同步回调 fake sink；坏选区只影响 SetSelection。
        let hr = unsafe { store.RequestLock(LOCK_READWRITE) }.expect("lock grant");
        assert_eq!(hr, S_OK);
        {
            let state = sink_state.borrow();
            assert_eq!(
                state.selection_results,
                vec![Err(TS_E_INVALIDPOS.0)],
                "代理对内部的 ACP 位置必须 fail closed"
            );
            assert_eq!(
                state.selection_readback,
                vec![(true, 1, 0, 0, TS_AE_NONE.0)],
                "被拒绝的选区不得改写文档选区"
            );
        }
        assert!(shared.borrow().pending_selection.is_none());

        sink_state.borrow_mut().callback_store = None;
        // SAFETY：unknown 就是此前 advise 的同一 sink 身份。
        unsafe {
            store.UnadviseSink(&unknown).expect("unadvise fake sink");
        }
    }

    #[test]
    fn request_lock_rejects_sync_reentry_and_queues_async_reentry() {
        let (store, _shared) = com_store("abcd", DocumentSelection::new(0, 0));
        let (sink, sink_state) = fake_sink(FakeSinkState {
            lock_action: FakeLockAction::ReenterLocks,
            ..FakeSinkState::default()
        });
        let unknown: IUnknown = sink.cast().expect("sink as IUnknown");
        // SAFETY：sink 与 store 都是本测试拥有的有效 COM 对象。
        unsafe {
            store
                .AdviseSink(&ITextStoreACPSink::IID, &unknown, 0)
                .expect("advise fake sink");
        }
        sink_state.borrow_mut().callback_store = Some(store.clone());

        // SAFETY：RequestLock 会先同步回调写锁，再排空异步只读锁。
        let hr = unsafe { store.RequestLock(LOCK_READWRITE) }.expect("lock grant");
        assert_eq!(hr, S_OK);
        {
            let state = sink_state.borrow();
            assert_eq!(
                state.events,
                vec![
                    FakeSinkEvent::LockGranted(LOCK_READWRITE),
                    FakeSinkEvent::LockGranted(LOCK_READ),
                ],
                "异步重入只能在当前锁释放后再回调"
            );
            assert_eq!(
                state.reentrant_results,
                vec![Ok(TS_E_SYNCHRONOUS.0), Ok(TS_S_ASYNC.0)],
                "同步重入必须拒绝，异步重入必须返回排队状态"
            );
        }

        sink_state.borrow_mut().callback_store = None;
        // SAFETY：unknown 就是此前 advise 的同一 sink 身份。
        unsafe {
            store.UnadviseSink(&unknown).expect("unadvise fake sink");
        }
    }

    #[test]
    fn find_next_attr_transition_validates_lock_positions_and_out_pointers() {
        let (store, shared) = com_store("abcd", DocumentSelection::new(0, 0));
        let mut next = 0;
        let mut found = BOOL(1);
        let mut offset = 99;

        let no_lock = unsafe {
            store.FindNextAttrTransition(0, 4, &[], 0, &mut next, &mut found, &mut offset)
        };
        assert_eq!(no_lock.unwrap_err().code(), TS_E_NOLOCK);

        {
            let mut state = shared.borrow_mut();
            assert_eq!(
                state.doc.request_lock(LOCK_READ).unwrap(),
                LockRequestDecision::GrantNow { flags: LOCK_READ }
            );
        }
        unsafe {
            store
                .FindNextAttrTransition(1, 3, &[], 0, &mut next, &mut found, &mut offset)
                .unwrap();
        }
        assert_eq!(next, 3);
        assert_eq!(found, BOOL(0));
        assert_eq!(offset, -1);

        let bad_end = unsafe {
            store.FindNextAttrTransition(0, 5, &[], 0, &mut next, &mut found, &mut offset)
        };
        assert_eq!(bad_end.unwrap_err().code(), TS_E_INVALIDPOS);

        let bad_start = unsafe {
            store.FindNextAttrTransition(-1, 2, &[], 0, &mut next, &mut found, &mut offset)
        };
        assert_eq!(bad_start.unwrap_err().code(), TS_E_INVALIDPOS);

        let null_next = unsafe {
            store.FindNextAttrTransition(
                0,
                4,
                &[],
                0,
                std::ptr::null_mut(),
                &mut found,
                &mut offset,
            )
        };
        assert_eq!(null_next.unwrap_err().code(), E_POINTER);
    }
}
