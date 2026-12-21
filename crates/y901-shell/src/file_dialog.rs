//! 跨平台文件与目录选择对话框。
//!
//! 当前只有 Windows 提供原生实现：
//!
//! - 打开文件、保存文件与选择目录都使用系统 Common Item Dialog；
//! - 返回的是文件系统路径，不接受虚拟 shell 项；
//! - [`FileDialog::show`] 是模态调用，必须从有消息循环的 UI 线程调用；
//! - 用户取消返回 `Ok(None)`，不是错误；
//! - Linux/X11、Web 和未支持平台返回 [`FileDialogError::Unsupported`]。
//!
//! Windows 实现会自动确保调用线程完成 COM 初始化（必要时建立 STA），
//! 并以同一进程的前台窗口作为对话框 owner。公开 API 不暴露 `HWND` 或
//! 其他平台句柄。
//!
//! 自动化测试覆盖 COM 对象创建、选项与过滤器配置；真实系统对话框的
//! 交互验收仍属于 Windows 手工运行项，不能用编译或单测替代。

use std::error::Error;
use std::fmt;
use std::path::PathBuf;

/// 文件对话框的模式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileDialogKind {
    /// 选择一个或多个已存在的文件。
    OpenFile,
    /// 选择一个保存路径。
    SaveFile,
    /// 选择一个已存在的目录。
    PickFolder,
}

/// 文件类型过滤器。
///
/// 每个 pattern 是 Windows 通用对话框使用的通配符，例如 `*.txt`。
/// 多个 pattern 会以分号连接；pattern 必须包含 `*` 或 `?`，不能包含
/// NUL 或分号。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileFilter {
    name: String,
    patterns: Vec<String>,
}

impl FileFilter {
    /// 创建一个过滤器。
    ///
    /// `patterns` 为空、名称为空或 pattern 不合法时不会在这里 panic；
    /// [`FileDialog::show`] 会返回 [`FileDialogError::InvalidRequest`]。
    pub fn new<I, S>(name: impl Into<String>, patterns: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            name: name.into(),
            patterns: patterns.into_iter().map(Into::into).collect(),
        }
    }

    /// 过滤器显示名称。
    pub fn name(&self) -> &str {
        &self.name
    }

    /// 过滤器通配符列表。
    pub fn patterns(&self) -> &[String] {
        &self.patterns
    }
}

/// 文件对话框构造器。
///
/// 用法：
///
/// ```no_run
/// use y901_shell::file_dialog::{FileDialog, FileFilter};
///
/// let selected = FileDialog::open_file()
///     .title("打开资源")
///     .filter(FileFilter::new("文本", ["*.txt", "*.md"]))
///     .show()?;
///
/// if let Some(paths) = selected {
///     println!("{} 个文件", paths.len());
/// }
/// # Ok::<(), y901_shell::file_dialog::FileDialogError>(())
/// ```
#[derive(Clone, Debug)]
pub struct FileDialog {
    kind: FileDialogKind,
    title: Option<String>,
    initial_directory: Option<PathBuf>,
    file_name: Option<String>,
    filters: Vec<FileFilter>,
    multi_select: bool,
    default_extension: Option<String>,
    overwrite_prompt: bool,
}

impl FileDialog {
    /// 构建“打开文件”对话框。
    pub fn open_file() -> Self {
        Self::new(FileDialogKind::OpenFile)
    }

    /// 构建“保存文件”对话框。
    ///
    /// 默认启用覆盖确认。
    pub fn save_file() -> Self {
        Self::new(FileDialogKind::SaveFile)
    }

    /// 构建“选择目录”对话框。
    pub fn pick_folder() -> Self {
        Self::new(FileDialogKind::PickFolder)
    }

    fn new(kind: FileDialogKind) -> Self {
        Self {
            kind,
            title: None,
            initial_directory: None,
            file_name: None,
            filters: Vec::new(),
            multi_select: false,
            default_extension: None,
            overwrite_prompt: kind == FileDialogKind::SaveFile,
        }
    }

    /// 对话框标题。
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// 初始目录。必须是绝对路径且实际存在。
    pub fn initial_directory(mut self, directory: impl Into<PathBuf>) -> Self {
        self.initial_directory = Some(directory.into());
        self
    }

    /// 打开/保存对话框中预填的文件名。
    ///
    /// 只接受文件名，不接受带路径分隔符的路径。目录选择模式不支持该选项。
    pub fn file_name(mut self, file_name: impl Into<String>) -> Self {
        self.file_name = Some(file_name.into());
        self
    }

    /// 追加一个文件类型过滤器。
    ///
    /// 目录选择模式不支持过滤器。
    pub fn filter(mut self, filter: FileFilter) -> Self {
        self.filters.push(filter);
        self
    }

    /// 是否允许一次选择多个文件。
    ///
    /// 只有打开文件模式支持多选；其他模式设置为 `true` 会在
    /// [`FileDialog::show`] 时返回 [`FileDialogError::InvalidRequest`]。
    pub fn multi_select(mut self, enabled: bool) -> Self {
        self.multi_select = enabled;
        self
    }

    /// 保存文件的默认扩展名。
    ///
    /// 可带或不带前导点；最终会以不带点形式传给系统对话框。
    /// 只有保存文件模式支持该选项。
    pub fn default_extension(mut self, extension: impl Into<String>) -> Self {
        self.default_extension = Some(extension.into().trim_start_matches('.').to_string());
        self
    }

    /// 保存文件时是否在目标已存在时请求覆盖确认。
    ///
    /// 只有保存文件模式支持该选项。
    pub fn overwrite_prompt(mut self, enabled: bool) -> Self {
        self.overwrite_prompt = enabled;
        self
    }

    /// 对话框模式。
    pub fn kind(&self) -> FileDialogKind {
        self.kind
    }

    /// 当前平台是否提供原生文件对话框。
    ///
    /// 这不代表当前环境一定允许显示窗口；无桌面会话时系统调用仍可能失败。
    pub const fn is_supported() -> bool {
        cfg!(target_os = "windows")
    }

    /// 显示模态对话框。
    ///
    /// 返回值：
    /// - `Ok(None)`：用户取消；
    /// - `Ok(Some(paths))`：至少选择一个文件系统路径；多选时保持系统返回顺序；
    /// - `Err(...)`：参数无效、平台不支持或系统调用失败。
    ///
    /// # 线程要求
    ///
    /// Windows 下必须从有消息循环的 UI 线程调用。函数会确保当前线程完成
    /// COM 初始化；如果线程已经在其他 apartment，则沿用现有 apartment。
    pub fn show(&self) -> Result<Option<Vec<PathBuf>>, FileDialogError> {
        self.validate()?;

        #[cfg(target_os = "windows")]
        {
            win::show(self)
        }
        #[cfg(not(target_os = "windows"))]
        {
            Err(FileDialogError::Unsupported)
        }
    }

    fn validate(&self) -> Result<(), FileDialogError> {
        if let Some(title) = &self.title {
            validate_text("title", title)?;
        }

        if let Some(directory) = &self.initial_directory {
            if !directory.is_absolute() {
                return Err(invalid_request("initial_directory 必须是绝对路径"));
            }
        }

        if let Some(name) = &self.file_name {
            validate_text("file_name", name)?;
            if self.kind == FileDialogKind::PickFolder {
                return Err(invalid_request("目录选择模式不支持 file_name"));
            }
            if name == "." || name == ".." || name.chars().any(is_forbidden_file_name_char) {
                return Err(invalid_request(
                    "file_name 只能是 Windows 合法文件名，不能包含路径或控制字符",
                ));
            }
        }

        if self.kind == FileDialogKind::PickFolder {
            if !self.filters.is_empty() {
                return Err(invalid_request("目录选择模式不支持文件过滤器"));
            }
            if self.default_extension.is_some() {
                return Err(invalid_request("目录选择模式不支持默认扩展名"));
            }
        }

        if self.kind != FileDialogKind::OpenFile && self.multi_select {
            return Err(invalid_request("只有打开文件模式支持多选"));
        }

        if self.kind != FileDialogKind::SaveFile {
            if self.default_extension.is_some() {
                return Err(invalid_request("只有保存文件模式支持默认扩展名"));
            }
            if self.overwrite_prompt {
                return Err(invalid_request("只有保存文件模式支持覆盖确认"));
            }
        }

        if let Some(extension) = &self.default_extension {
            if extension.is_empty() {
                return Err(invalid_request("default_extension 不能为空"));
            }
            if extension.chars().any(is_forbidden_file_name_char) {
                return Err(invalid_request("default_extension 含非法字符"));
            }
        }

        for filter in &self.filters {
            if filter.name.trim().is_empty() {
                return Err(invalid_request("过滤器名称不能为空"));
            }
            validate_text("filter name", &filter.name)?;
            if filter.patterns.is_empty() {
                return Err(invalid_request("过滤器至少需要一个 pattern"));
            }
            for pattern in &filter.patterns {
                if pattern.is_empty() {
                    return Err(invalid_request("过滤器 pattern 不能为空"));
                }
                validate_text("filter pattern", pattern)?;
                if pattern.contains(';') {
                    return Err(invalid_request("过滤器 pattern 不能包含分号"));
                }
                if !pattern.contains('*') && !pattern.contains('?') {
                    return Err(invalid_request(
                        "过滤器 pattern 必须包含 * 或 ?（例如 *.txt）",
                    ));
                }
            }
        }

        Ok(())
    }
}

/// 文件对话框错误。
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FileDialogError {
    /// 当前平台没有原生文件对话框实现。
    Unsupported,
    /// 调用方提供了非法参数。
    InvalidRequest(String),
    /// 系统调用失败；`hresult` 是 Windows HRESULT，其他平台不使用该字段。
    Platform {
        /// 失败的系统操作名称，用于诊断。
        operation: &'static str,
        /// Windows HRESULT；负值表示失败。
        hresult: i32,
    },
    /// 系统报告成功，但返回了无法转换的路径或空选择。
    InvalidResult(&'static str),
}

impl fmt::Display for FileDialogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported => write!(f, "当前平台不支持原生文件对话框"),
            Self::InvalidRequest(message) => write!(f, "文件对话框参数无效：{message}"),
            Self::Platform { operation, hresult } => write!(
                f,
                "文件对话框系统调用失败：{operation}（HRESULT 0x{:08X}）",
                *hresult as u32
            ),
            Self::InvalidResult(message) => write!(f, "文件对话框返回结果无效：{message}"),
        }
    }
}

impl Error for FileDialogError {}

fn invalid_request(message: impl Into<String>) -> FileDialogError {
    FileDialogError::InvalidRequest(message.into())
}

fn validate_text(field: &'static str, value: &str) -> Result<(), FileDialogError> {
    if value.contains('\0') {
        return Err(invalid_request(format!("{field} 不能包含 NUL")));
    }
    Ok(())
}

fn is_forbidden_file_name_char(ch: char) -> bool {
    ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
}

#[cfg(target_os = "windows")]
mod win {
    use super::{invalid_request, FileDialog, FileDialogError, FileDialogKind, FileFilter};
    use std::ffi::{c_void, OsString};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::ffi::OsStringExt;
    use std::path::{Path, PathBuf};
    use std::ptr::{null, null_mut};
    use std::slice;

    use windows_sys::core::{GUID, HRESULT, PCWSTR, PWSTR};
    use windows_sys::Win32::Foundation::{ERROR_CANCELLED, HWND, RPC_E_CHANGED_MODE};
    use windows_sys::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
    use windows_sys::Win32::UI::Shell::{
        SHCreateItemFromParsingName, FILEOPENDIALOGOPTIONS, FOS_ALLOWMULTISELECT,
        FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_OVERWRITEPROMPT,
        FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetAncestor, GetForegroundWindow, GetWindowThreadProcessId, GA_ROOT,
    };

    type QueryInterfaceFn =
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT;
    type AddRefFn = unsafe extern "system" fn(*mut c_void) -> u32;
    type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;
    type ShowFn = unsafe extern "system" fn(*mut c_void, HWND) -> HRESULT;

    const CLSID_FILE_OPEN_DIALOG: GUID = GUID::from_u128(0xDC1C5A9C_E88A_4DDE_A5A1_60F82A20AEF7);
    const CLSID_FILE_SAVE_DIALOG: GUID = GUID::from_u128(0xC0B4E2F3_BA21_4773_8DBA_335EC946EB8B);
    const IID_IFILE_OPEN_DIALOG: GUID = GUID::from_u128(0xD57C7288_D4AD_4768_BE02_9D969532D960);
    const IID_IFILE_SAVE_DIALOG: GUID = GUID::from_u128(0x84BCCD23_5FDE_4CDB_AEA4_AF64B83D78AB);
    const IID_ISHELL_ITEM: GUID = GUID::from_u128(0x43826D1E_E718_42EE_BC55_A1E261C37BFE);
    const HRESULT_CANCELLED: HRESULT = ((ERROR_CANCELLED & 0x0000_FFFF) | 0x8007_0000) as i32;

    #[repr(C)]
    struct ComDlgFilterSpec {
        name: PCWSTR,
        spec: PCWSTR,
    }

    // IUnknown + IModalWindow + IFileDialog。字段顺序必须与 ShObjIdl.h 完全一致。
    #[repr(C)]
    struct IFileDialogVtbl {
        query_interface: QueryInterfaceFn,
        add_ref: AddRefFn,
        release: ReleaseFn,
        show: ShowFn,
        set_file_types:
            unsafe extern "system" fn(*mut c_void, u32, *const ComDlgFilterSpec) -> HRESULT,
        set_file_type_index: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT,
        get_file_type_index: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT,
        advise: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut u32) -> HRESULT,
        unadvise: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT,
        set_options: unsafe extern "system" fn(*mut c_void, FILEOPENDIALOGOPTIONS) -> HRESULT,
        get_options: unsafe extern "system" fn(*mut c_void, *mut FILEOPENDIALOGOPTIONS) -> HRESULT,
        set_default_folder: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
        set_folder: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
        get_folder: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
        get_current_selection: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
        set_file_name: unsafe extern "system" fn(*mut c_void, PCWSTR) -> HRESULT,
        get_file_name: unsafe extern "system" fn(*mut c_void, *mut PWSTR) -> HRESULT,
        set_title: unsafe extern "system" fn(*mut c_void, PCWSTR) -> HRESULT,
        set_ok_button_label: unsafe extern "system" fn(*mut c_void, PCWSTR) -> HRESULT,
        set_file_name_label: unsafe extern "system" fn(*mut c_void, PCWSTR) -> HRESULT,
        get_result: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
        add_place: unsafe extern "system" fn(*mut c_void, *mut c_void, u32) -> HRESULT,
        set_default_extension: unsafe extern "system" fn(*mut c_void, PCWSTR) -> HRESULT,
        close: unsafe extern "system" fn(*mut c_void, HRESULT) -> HRESULT,
        set_client_guid: unsafe extern "system" fn(*mut c_void, *const GUID) -> HRESULT,
        clear_client_data: unsafe extern "system" fn(*mut c_void) -> HRESULT,
        set_filter: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
    }

    // IFileOpenDialog 在 IFileDialog 之后追加两个方法；保存对话框不会走这里。
    #[repr(C)]
    struct IFileOpenDialogVtbl {
        base: IFileDialogVtbl,
        get_results: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
        get_selected_items: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    }

    #[repr(C)]
    struct IShellItemVtbl {
        query_interface: QueryInterfaceFn,
        add_ref: AddRefFn,
        release: ReleaseFn,
        bind_to_handler: unsafe extern "system" fn(
            *mut c_void,
            *mut c_void,
            *const GUID,
            *const GUID,
            *mut *mut c_void,
        ) -> HRESULT,
        get_parent: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
        get_display_name: unsafe extern "system" fn(*mut c_void, i32, *mut PWSTR) -> HRESULT,
        get_attributes: unsafe extern "system" fn(*mut c_void, u32, *mut u32) -> HRESULT,
        compare: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *mut i32) -> HRESULT,
    }

    #[repr(C)]
    struct IShellItemArrayVtbl {
        query_interface: QueryInterfaceFn,
        add_ref: AddRefFn,
        release: ReleaseFn,
        bind_to_handler: unsafe extern "system" fn(
            *mut c_void,
            *mut c_void,
            *const GUID,
            *const GUID,
            *mut *mut c_void,
        ) -> HRESULT,
        get_property_store:
            unsafe extern "system" fn(*mut c_void, u32, *const GUID, *mut *mut c_void) -> HRESULT,
        get_property_description_list: unsafe extern "system" fn(
            *mut c_void,
            *const c_void,
            *const GUID,
            *mut *mut c_void,
        ) -> HRESULT,
        get_attributes: unsafe extern "system" fn(*mut c_void, u32, u32, *mut u32) -> HRESULT,
        get_count: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT,
        get_item_at: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT,
        enum_items: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    }

    /// 从 COM 对象首字段读取 vtable。调用方必须保证对象类型与 `T` 的字段顺序一致。
    unsafe fn vtbl<T>(object: *mut c_void) -> &'static T {
        &*(*(object as *mut *const T))
    }

    unsafe fn release(object: *mut c_void) {
        if object.is_null() {
            return;
        }
        #[repr(C)]
        struct Unknown {
            lp_vtbl: *const UnknownVtbl,
        }
        #[repr(C)]
        struct UnknownVtbl {
            query_interface: QueryInterfaceFn,
            add_ref: AddRefFn,
            release: ReleaseFn,
        }
        let unknown = object as *mut Unknown;
        ((*(*unknown).lp_vtbl).release)(object);
    }

    macro_rules! owned_com {
        ($name:ident) => {
            struct $name(*mut c_void);

            impl $name {
                unsafe fn from_raw(ptr: *mut c_void) -> Option<Self> {
                    (!ptr.is_null()).then_some(Self(ptr))
                }

                fn as_ptr(&self) -> *mut c_void {
                    self.0
                }
            }

            impl Drop for $name {
                fn drop(&mut self) {
                    // SAFETY: `from_raw` 是唯一写入路径，且该类型不实现 Clone；
                    // 因此此处对该接口只执行一次 Release。
                    unsafe { release(self.0) }
                }
            }
        };
    }

    owned_com!(DialogPtr);
    owned_com!(ShellItemPtr);
    owned_com!(ShellItemArrayPtr);

    pub(super) struct ComApartment {
        uninitialize: bool,
    }

    impl ComApartment {
        pub(super) fn initialize() -> Result<Self, FileDialogError> {
            let flags = (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32;
            // SAFETY: `null` 是 CoInitializeEx 要求的保留参数；flags 由固定常量组成。
            let hr = unsafe { CoInitializeEx(null(), flags) };
            if hr >= 0 {
                Ok(Self { uninitialize: true })
            } else if hr == RPC_E_CHANGED_MODE {
                // 线程已经在其他 apartment 中初始化 COM。继续使用现有 apartment，
                // 但不得调用 CoUninitialize，否则会抵消其他组件持有的初始化计数。
                Ok(Self {
                    uninitialize: false,
                })
            } else {
                Err(platform_error("CoInitializeEx", hr))
            }
        }
    }

    impl Drop for ComApartment {
        fn drop(&mut self) {
            if self.uninitialize {
                // SAFETY: 只有 CoInitializeEx 返回成功（含 S_FALSE）时才设置该标志。
                unsafe { CoUninitialize() };
            }
        }
    }

    pub(super) struct PreparedDialog {
        raw: DialogPtr,
        kind: FileDialogKind,
        multi_select: bool,
        // 必须先释放 COM 对象，再反初始化 apartment：字段按声明顺序析构。
        _apartment: ComApartment,
    }

    struct WideFilterSet {
        // 这两个 Vec 的唯一职责是让 raw 中的指针在 SetFileTypes 调用期间保持有效。
        _names: Vec<Vec<u16>>,
        _specs: Vec<Vec<u16>>,
        raw: Vec<ComDlgFilterSpec>,
    }

    pub(super) fn show(dialog: &FileDialog) -> Result<Option<Vec<PathBuf>>, FileDialogError> {
        let prepared = prepare(dialog)?;
        prepared.show()
    }

    pub(super) fn prepare(dialog: &FileDialog) -> Result<PreparedDialog, FileDialogError> {
        let apartment = ComApartment::initialize()?;
        let (clsid, iid) = match dialog.kind {
            FileDialogKind::OpenFile => (CLSID_FILE_OPEN_DIALOG, IID_IFILE_OPEN_DIALOG),
            FileDialogKind::SaveFile => (CLSID_FILE_SAVE_DIALOG, IID_IFILE_SAVE_DIALOG),
            FileDialogKind::PickFolder => (CLSID_FILE_OPEN_DIALOG, IID_IFILE_OPEN_DIALOG),
        };

        let mut raw = null_mut();
        // SAFETY: GUID/CLSCTX 均为本模块常量；raw 是有效的栈上输出指针。
        let hr =
            unsafe { CoCreateInstance(&clsid, null_mut(), CLSCTX_INPROC_SERVER, &iid, &mut raw) };
        if hr < 0 {
            return Err(platform_error("CoCreateInstance", hr));
        }

        // SAFETY: CoCreateInstance 成功时 raw 是未转移所有权的接口指针。
        let raw = unsafe { DialogPtr::from_raw(raw) }
            .ok_or(FileDialogError::InvalidResult("对话框接口指针为空"))?;

        let prepared = PreparedDialog {
            raw,
            kind: dialog.kind,
            multi_select: dialog.multi_select,
            _apartment: apartment,
        };

        // SAFETY: prepared.raw 由 CoCreateInstance 返回且尚未释放；配置期间保持存活。
        unsafe { configure(dialog, &prepared) }?;
        Ok(prepared)
    }

    unsafe fn configure(
        dialog: &FileDialog,
        prepared: &PreparedDialog,
    ) -> Result<(), FileDialogError> {
        let raw = prepared.raw.as_ptr();
        let table = vtbl::<IFileDialogVtbl>(raw);

        if let Some(title) = &dialog.title {
            let title = wide_null(title)?;
            let hr = (table.set_title)(raw, title.as_ptr());
            if hr < 0 {
                return Err(platform_error("IFileDialog::SetTitle", hr));
            }
        }

        if !dialog.filters.is_empty() {
            let filters = prepare_filters(&dialog.filters)?;
            let count = u32::try_from(filters.raw.len())
                .map_err(|_| invalid_request("过滤器数量超出系统限制"))?;
            let hr = (table.set_file_types)(raw, count, filters.raw.as_ptr());
            if hr < 0 {
                return Err(platform_error("IFileDialog::SetFileTypes", hr));
            }
        }

        if let Some(directory) = &dialog.initial_directory {
            if !directory.is_dir() {
                return Err(invalid_request("initial_directory 不存在或不是目录"));
            }
            let folder = shell_item_from_path(directory)?;
            let hr = (table.set_folder)(raw, folder.as_ptr());
            if hr < 0 {
                return Err(platform_error("IFileDialog::SetFolder", hr));
            }
        }

        if let Some(file_name) = &dialog.file_name {
            let file_name = wide_null(file_name)?;
            let hr = (table.set_file_name)(raw, file_name.as_ptr());
            if hr < 0 {
                return Err(platform_error("IFileDialog::SetFileName", hr));
            }
        }

        let mut options: FILEOPENDIALOGOPTIONS = 0;
        let hr = (table.get_options)(raw, &mut options);
        if hr < 0 {
            return Err(platform_error("IFileDialog::GetOptions", hr));
        }

        options |= FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR;
        match dialog.kind {
            FileDialogKind::OpenFile => {
                options |= FOS_FILEMUSTEXIST;
                if dialog.multi_select {
                    options |= FOS_ALLOWMULTISELECT;
                }
            }
            FileDialogKind::SaveFile => {
                if dialog.overwrite_prompt {
                    options |= FOS_OVERWRITEPROMPT;
                } else {
                    // IFileSaveDialog 默认启用覆盖确认；关闭时必须显式清除该位，
                    // 仅依赖 OR 会保留系统默认值。
                    options &= !FOS_OVERWRITEPROMPT;
                }
            }
            FileDialogKind::PickFolder => {
                options |= FOS_PICKFOLDERS;
            }
        }
        let hr = (table.set_options)(raw, options);
        if hr < 0 {
            return Err(platform_error("IFileDialog::SetOptions", hr));
        }

        if let Some(extension) = &dialog.default_extension {
            let extension = wide_null(extension)?;
            let hr = (table.set_default_extension)(raw, extension.as_ptr());
            if hr < 0 {
                return Err(platform_error("IFileDialog::SetDefaultExtension", hr));
            }
        }

        Ok(())
    }

    fn prepare_filters(filters: &[FileFilter]) -> Result<WideFilterSet, FileDialogError> {
        let names = filters
            .iter()
            .map(|filter| wide_null(&filter.name))
            .collect::<Result<Vec<_>, _>>()?;
        let specs = filters
            .iter()
            .map(|filter| wide_null(&filter.patterns.join(";")))
            .collect::<Result<Vec<_>, _>>()?;
        let raw = names
            .iter()
            .zip(specs.iter())
            .map(|(name, spec)| ComDlgFilterSpec {
                name: name.as_ptr(),
                spec: spec.as_ptr(),
            })
            .collect();
        Ok(WideFilterSet {
            _names: names,
            _specs: specs,
            raw,
        })
    }

    fn shell_item_from_path(path: &Path) -> Result<ShellItemPtr, FileDialogError> {
        let path = path_wide(path)?;
        let mut raw = null_mut();
        // SAFETY: path 是以 NUL 结尾的宽字符串；pbc 为可空保留参数；
        // IID 和输出指针均有效。
        let hr = unsafe {
            SHCreateItemFromParsingName(path.as_ptr(), null_mut(), &IID_ISHELL_ITEM, &mut raw)
        };
        if hr < 0 {
            return Err(invalid_request(
                "initial_directory 不存在、不可访问或不是文件系统目录",
            ));
        }
        // SAFETY: 成功时 raw 是未转移所有权的 IShellItem 指针。
        unsafe { ShellItemPtr::from_raw(raw) }
            .ok_or(FileDialogError::InvalidResult("IShellItem 指针为空"))
    }

    impl PreparedDialog {
        fn show(self) -> Result<Option<Vec<PathBuf>>, FileDialogError> {
            let raw = self.raw.as_ptr();
            let owner = dialog_owner();
            // SAFETY: raw 是存活的 IFileDialog 对象；owner 为 null 或当前进程的顶层窗口。
            let hr = unsafe { (vtbl::<IFileDialogVtbl>(raw).show)(raw, owner) };
            if hr == HRESULT_CANCELLED {
                return Ok(None);
            }
            if hr < 0 {
                return Err(platform_error("IFileDialog::Show", hr));
            }

            // SAFETY: Show 返回成功后，对话框仍由 self.raw 持有，结果接口可安全读取。
            let paths = unsafe { self.collect_results() }?;
            if paths.is_empty() {
                return Err(FileDialogError::InvalidResult("系统对话框返回空选择"));
            }
            Ok(Some(paths))
        }

        unsafe fn collect_results(&self) -> Result<Vec<PathBuf>, FileDialogError> {
            let raw = self.raw.as_ptr();
            if self.kind == FileDialogKind::OpenFile && self.multi_select {
                let table = vtbl::<IFileOpenDialogVtbl>(raw);
                let mut array_raw = null_mut();
                let hr = (table.get_results)(raw, &mut array_raw);
                if hr < 0 {
                    return Err(platform_error("IFileOpenDialog::GetResults", hr));
                }
                let array = ShellItemArrayPtr::from_raw(array_raw)
                    .ok_or(FileDialogError::InvalidResult("IShellItemArray 指针为空"))?;
                let array_table = vtbl::<IShellItemArrayVtbl>(array.as_ptr());
                let mut count = 0u32;
                let hr = (array_table.get_count)(array.as_ptr(), &mut count);
                if hr < 0 {
                    return Err(platform_error("IShellItemArray::GetCount", hr));
                }
                if count == 0 {
                    return Ok(Vec::new());
                }

                let mut paths = Vec::with_capacity(count as usize);
                for index in 0..count {
                    let mut item_raw = null_mut();
                    let hr = (array_table.get_item_at)(array.as_ptr(), index, &mut item_raw);
                    if hr < 0 {
                        return Err(platform_error("IShellItemArray::GetItemAt", hr));
                    }
                    let item = ShellItemPtr::from_raw(item_raw)
                        .ok_or(FileDialogError::InvalidResult("IShellItem 指针为空"))?;
                    paths.push(shell_item_path(&item)?);
                }
                Ok(paths)
            } else {
                let table = vtbl::<IFileDialogVtbl>(raw);
                let mut item_raw = null_mut();
                let hr = (table.get_result)(raw, &mut item_raw);
                if hr < 0 {
                    return Err(platform_error("IFileDialog::GetResult", hr));
                }
                let item = ShellItemPtr::from_raw(item_raw)
                    .ok_or(FileDialogError::InvalidResult("IShellItem 指针为空"))?;
                Ok(vec![shell_item_path(&item)?])
            }
        }
    }

    fn shell_item_path(item: &ShellItemPtr) -> Result<PathBuf, FileDialogError> {
        let mut raw_name: PWSTR = null_mut();
        // SAFETY: item 是存活的 IShellItem；SIGDN_FILESYSPATH 要求成功时返回
        // CoTaskMemAlloc 分配的 NUL 结尾宽字符串。
        let hr = unsafe {
            (vtbl::<IShellItemVtbl>(item.as_ptr()).get_display_name)(
                item.as_ptr(),
                SIGDN_FILESYSPATH,
                &mut raw_name,
            )
        };
        if hr < 0 {
            return Err(platform_error("IShellItem::GetDisplayName", hr));
        }
        // SAFETY: GetDisplayName 成功时 raw_name 为未转移所有权的 CoTaskMem 字符串。
        let name = unsafe { CoTaskMemWide::from_raw(raw_name) }
            .ok_or(FileDialogError::InvalidResult("文件系统路径为空"))?;
        let wide = name.as_slice();
        if wide.is_empty() {
            return Err(FileDialogError::InvalidResult("文件系统路径为空"));
        }
        Ok(PathBuf::from(OsString::from_wide(wide)))
    }

    struct CoTaskMemWide {
        ptr: PWSTR,
    }

    impl CoTaskMemWide {
        unsafe fn from_raw(ptr: PWSTR) -> Option<Self> {
            (!ptr.is_null()).then_some(Self { ptr })
        }

        fn as_slice(&self) -> &[u16] {
            let mut len = 0usize;
            // SAFETY: COM 契约保证 ptr 指向 NUL 结尾的可读宽字符串。
            unsafe {
                while *self.ptr.add(len) != 0 {
                    len += 1;
                }
                slice::from_raw_parts(self.ptr, len)
            }
        }
    }

    impl Drop for CoTaskMemWide {
        fn drop(&mut self) {
            // SAFETY: ptr 来自 GetDisplayName 的 CoTaskMemAlloc，所有权在本结构体。
            unsafe { CoTaskMemFree(self.ptr.cast()) };
        }
    }

    pub(super) fn dialog_owner() -> HWND {
        // SAFETY: 所有调用都是只读查询；无效窗口句柄只返回 null/0。
        unsafe {
            let active = GetActiveWindow();
            let active = current_process_root(active);
            if !active.is_null() {
                return active;
            }

            let foreground = GetForegroundWindow();
            current_process_root(foreground)
        }
    }

    pub(super) unsafe fn current_process_root(candidate: HWND) -> HWND {
        if candidate.is_null() {
            return null_mut();
        }
        let mut process_id = 0u32;
        GetWindowThreadProcessId(candidate, &mut process_id);
        if process_id != GetCurrentProcessId() {
            return null_mut();
        }
        let root = GetAncestor(candidate, GA_ROOT);
        if root.is_null() {
            candidate
        } else {
            root
        }
    }

    fn wide_null(text: &str) -> Result<Vec<u16>, FileDialogError> {
        if text.contains('\0') {
            return Err(invalid_request("文本字段不能包含 NUL"));
        }
        Ok(text.encode_utf16().chain(std::iter::once(0)).collect())
    }

    fn path_wide(path: &Path) -> Result<Vec<u16>, FileDialogError> {
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err(invalid_request("路径不能包含 NUL"));
        }
        wide.push(0);
        Ok(wide)
    }

    fn platform_error(operation: &'static str, hresult: HRESULT) -> FileDialogError {
        FileDialogError::Platform { operation, hresult }
    }

    #[cfg(test)]
    impl PreparedDialog {
        pub(super) fn kind_for_test(&self) -> FileDialogKind {
            self.kind
        }

        pub(super) fn options_for_test(&self) -> Result<u32, FileDialogError> {
            let mut options = 0u32;
            // SAFETY: self.raw 是存活且已配置完成的 IFileDialog 对象。
            let hr = unsafe {
                (vtbl::<IFileDialogVtbl>(self.raw.as_ptr()).get_options)(
                    self.raw.as_ptr(),
                    &mut options,
                )
            };
            if hr < 0 {
                return Err(platform_error("IFileDialog::GetOptions", hr));
            }
            Ok(options)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FileDialog, FileDialogError, FileDialogKind, FileFilter};

    #[test]
    fn open_and_save_constructors_have_expected_defaults() {
        let open = FileDialog::open_file();
        assert_eq!(open.kind(), FileDialogKind::OpenFile);
        assert!(!open.multi_select);
        assert!(!open.overwrite_prompt);

        let save = FileDialog::save_file();
        assert_eq!(save.kind(), FileDialogKind::SaveFile);
        assert!(save.overwrite_prompt);
    }

    #[test]
    fn filters_require_a_wildcard() {
        let dialog = FileDialog::open_file().filter(FileFilter::new("Text", ["txt"]));
        assert!(matches!(
            dialog.validate(),
            Err(FileDialogError::InvalidRequest(_))
        ));
    }

    #[test]
    fn folder_mode_rejects_file_only_options() {
        let with_filter = FileDialog::pick_folder().filter(FileFilter::new("Text", ["*.txt"]));
        assert!(matches!(
            with_filter.validate(),
            Err(FileDialogError::InvalidRequest(_))
        ));

        let with_name = FileDialog::pick_folder().file_name("notes.txt");
        assert!(matches!(
            with_name.validate(),
            Err(FileDialogError::InvalidRequest(_))
        ));
    }

    #[test]
    fn multi_select_is_limited_to_open_mode() {
        let save = FileDialog::save_file().multi_select(true);
        assert!(matches!(
            save.validate(),
            Err(FileDialogError::InvalidRequest(_))
        ));
    }

    #[test]
    fn initial_directory_must_be_absolute() {
        let dialog = FileDialog::open_file().initial_directory("relative/path");
        assert!(matches!(
            dialog.validate(),
            Err(FileDialogError::InvalidRequest(_))
        ));
    }

    #[test]
    fn text_fields_reject_nul() {
        let title = FileDialog::open_file().title("bad\0title");
        assert!(matches!(
            title.validate(),
            Err(FileDialogError::InvalidRequest(_))
        ));

        let filter = FileDialog::open_file().filter(FileFilter::new("bad\0name", ["*.txt"]));
        assert!(matches!(
            filter.validate(),
            Err(FileDialogError::InvalidRequest(_))
        ));
    }

    #[test]
    fn file_name_rejects_paths() {
        let dialog = FileDialog::open_file().file_name("dir/file.txt");
        assert!(matches!(
            dialog.validate(),
            Err(FileDialogError::InvalidRequest(_))
        ));

        let alternate_stream = FileDialog::save_file().file_name("notes.txt:secret");
        assert!(matches!(
            alternate_stream.validate(),
            Err(FileDialogError::InvalidRequest(_))
        ));
    }

    #[test]
    fn default_extension_is_normalized() {
        let dialog = FileDialog::save_file().default_extension(".txt");
        assert_eq!(dialog.default_extension.as_deref(), Some("txt"));
        assert!(dialog.validate().is_ok());
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn show_is_explicitly_unsupported_off_windows() {
        let result = FileDialog::open_file().show();
        assert_eq!(result, Err(FileDialogError::Unsupported));
    }

    #[cfg(target_os = "windows")]
    mod windows {
        use super::super::win;
        use super::super::{FileDialog, FileDialogKind, FileFilter};
        use windows_sys::Win32::UI::Shell::{
            FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_OVERWRITEPROMPT, FOS_PICKFOLDERS,
        };

        #[test]
        fn com_apartment_initializes_on_a_fresh_thread() {
            std::thread::spawn(|| {
                let apartment =
                    win::ComApartment::initialize().expect("fresh thread should initialize COM");
                drop(apartment);
            })
            .join()
            .expect("COM initialization test thread should not panic");
        }

        #[test]
        fn open_dialog_configuration_is_applied_without_showing() {
            let dialog = FileDialog::open_file()
                .title("Open")
                .initial_directory(std::env::temp_dir())
                .file_name("notes.txt")
                .filter(FileFilter::new("Text", ["*.txt", "*.md"]))
                .multi_select(true);
            let prepared = win::prepare(&dialog).expect("open dialog should be constructed");
            let options = prepared
                .options_for_test()
                .expect("options should be readable");
            assert_ne!(options & FOS_ALLOWMULTISELECT, 0);
            assert_ne!(options & FOS_FILEMUSTEXIST, 0);
            assert_eq!(prepared.kind_for_test(), FileDialogKind::OpenFile);
        }

        #[test]
        fn save_dialog_configuration_is_applied_without_showing() {
            let dialog = FileDialog::save_file()
                .initial_directory(std::env::temp_dir())
                .file_name("notes.txt")
                .default_extension("txt");
            let prepared = win::prepare(&dialog).expect("save dialog should be constructed");
            let options = prepared
                .options_for_test()
                .expect("options should be readable");
            assert_ne!(options & FOS_OVERWRITEPROMPT, 0);
            assert_eq!(prepared.kind_for_test(), FileDialogKind::SaveFile);
        }

        #[test]
        fn save_dialog_can_disable_overwrite_prompt() {
            let dialog = FileDialog::save_file().overwrite_prompt(false);
            let prepared = win::prepare(&dialog).expect("save dialog should be constructed");
            let options = prepared
                .options_for_test()
                .expect("options should be readable");
            assert_eq!(options & FOS_OVERWRITEPROMPT, 0);
        }

        #[test]
        fn folder_dialog_configuration_is_applied_without_showing() {
            let dialog = FileDialog::pick_folder().initial_directory(std::env::temp_dir());
            let prepared = win::prepare(&dialog).expect("folder dialog should be constructed");
            let options = prepared
                .options_for_test()
                .expect("options should be readable");
            assert_ne!(options & FOS_PICKFOLDERS, 0);
            assert_eq!(prepared.kind_for_test(), FileDialogKind::PickFolder);
        }

        #[test]
        fn owner_lookup_never_returns_a_foreign_process_window() {
            let owner = win::dialog_owner();
            if !owner.is_null() {
                let root = unsafe { win::current_process_root(owner) };
                assert_eq!(root, owner, "owner should already be a top-level window");
            }
        }
    }
}
