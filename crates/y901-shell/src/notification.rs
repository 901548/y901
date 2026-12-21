//! 跨平台系统通知（当前 Windows 使用 WinRT Toast）。
//!
//! 与 `y901-widgets` 的应用内 `ToastQueue` 不同，本模块调用的是操作系统通知中心：
//!
//! - Windows 10/11：通过 WinRT `Windows.UI.Notifications` 发送 `ToastGeneric` 通知；
//! - Linux/X11、Web 与未支持平台返回 [`NotificationError::Unsupported`]；
//! - 自动化测试覆盖 WinRT 激活、对象创建、XML 生成与参数校验，不弹出真实通知；
//!   真实通知显示与通知中心交互属于 Windows 手工验收项。
//!
//! ## Windows AppUserModelID
//!
//! 未打包的 Win32 桌面应用要显示 Toast，需要为进程或开始菜单快捷方式注册
//! AppUserModelID（AUMID）：
//!
//! - 打包应用（MSIX）可以省略 [`Notification::app_id`]，系统使用包身份；
//! - 桌面应用通常通过带 AUMID 的开始菜单快捷方式，或
//!   `HKCU\Software\Classes\AppUserModelId\<AUMID>` 注册，然后设置
//!   [`Notification::app_id`]。
//!
//! 不满足时系统调用会返回 [`NotificationError::Platform`]，不会 panic。

use std::error::Error;
use std::fmt;

/// 一条系统通知。
///
/// 用法：
///
/// ```no_run
/// use y901_shell::notification::Notification;
///
/// Notification::new("构建完成")
///     .body("3 个警告，0 个错误")
///     .show()?;
/// # Ok::<(), y901_shell::notification::NotificationError>(())
/// ```
///
/// Windows 桌面应用通常还需要 [`Notification::app_id`]；详见模块文档。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notification {
    title: String,
    body: Option<String>,
    app_id: Option<String>,
}

impl Notification {
    /// 创建一条带标题的通知。
    ///
    /// 标题不能为空或全空白；校验在 [`Notification::show`] 时进行，
    /// 失败返回 [`NotificationError::InvalidRequest`]。
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            body: None,
            app_id: None,
        }
    }

    /// 设置通知正文。
    ///
    /// 空字符串会被忽略（XML 中只保留标题）。
    pub fn body(mut self, body: impl Into<String>) -> Self {
        self.body = Some(body.into());
        self
    }

    /// 设置 Windows AppUserModelID（AUMID）。
    ///
    /// 未打包桌面应用在 Windows 上显示 Toast 通常必须提供已注册的 AUMID；
    /// 打包应用可以省略。其他平台忽略该设置。
    pub fn app_id(mut self, app_id: impl Into<String>) -> Self {
        self.app_id = Some(app_id.into());
        self
    }

    /// 当前平台是否提供原生系统通知。
    ///
    /// 这不代表当前环境一定能显示通知：Windows 上仍取决于 AUMID 注册与
    /// 系统通知设置。
    pub const fn is_supported() -> bool {
        cfg!(target_os = "windows")
    }

    /// 显示通知。
    ///
    /// 返回值：
    /// - `Ok(())`：系统接受了通知请求（不代表用户一定看到了通知）；
    /// - `Err(NotificationError::Unsupported)`：当前平台没有原生实现；
    /// - `Err(NotificationError::InvalidRequest(_))`：标题、正文或 AUMID 非法；
    /// - `Err(NotificationError::Platform { .. })`：WinRT 或系统调用失败。
    pub fn show(&self) -> Result<(), NotificationError> {
        self.validate()?;

        #[cfg(target_os = "windows")]
        {
            win::show(self)
        }
        #[cfg(not(target_os = "windows"))]
        {
            Err(NotificationError::Unsupported)
        }
    }

    fn validate(&self) -> Result<(), NotificationError> {
        if self.title.trim().is_empty() {
            return Err(invalid_request("通知标题不能为空"));
        }
        validate_text("title", &self.title)?;

        if let Some(body) = &self.body {
            validate_text("body", body)?;
        }

        if let Some(app_id) = &self.app_id {
            validate_text("app_id", app_id)?;
            if app_id.trim().is_empty() {
                return Err(invalid_request("app_id 不能为空"));
            }
            if app_id.encode_utf16().count() > MAX_APP_ID_UTF16 {
                return Err(invalid_request("app_id 不能超过 128 个 UTF-16 码元"));
            }
        }

        Ok(())
    }
}

/// Windows AppUserModelID 的最大长度（UTF-16 码元）。
const MAX_APP_ID_UTF16: usize = 128;

/// 系统通知错误。
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum NotificationError {
    /// 当前平台没有原生系统通知实现。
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
    /// 系统报告成功，但返回了空接口指针或无法解析的结果。
    InvalidResult(&'static str),
}

impl fmt::Display for NotificationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported => write!(f, "当前平台不支持原生系统通知"),
            Self::InvalidRequest(message) => write!(f, "通知参数无效：{message}"),
            Self::Platform { operation, hresult } => write!(
                f,
                "系统通知调用失败：{operation}（HRESULT 0x{:08X}）",
                *hresult as u32
            ),
            Self::InvalidResult(message) => write!(f, "系统通知返回结果无效：{message}"),
        }
    }
}

impl Error for NotificationError {}

fn invalid_request(message: impl Into<String>) -> NotificationError {
    NotificationError::InvalidRequest(message.into())
}

fn validate_text(field: &'static str, value: &str) -> Result<(), NotificationError> {
    if value.chars().any(|ch| !is_xml_text_char(ch)) {
        return Err(invalid_request(format!(
            "{field} 含有控制字符或 XML 不允许的字符"
        )));
    }
    Ok(())
}

/// XML 1.0 文本节点允许的字符集合。
///
/// Rust `char` 不会是代理项，因此只需排除除 `\t`/`\n`/`\r` 之外的 C0 控制符
/// 以及 XML 1.0 明确保留的 U+FFFE、U+FFFF。
fn is_xml_text_char(ch: char) -> bool {
    matches!(ch, '\t' | '\n' | '\r') || (ch >= '\u{20}' && ch != '\u{FFFE}' && ch != '\u{FFFF}')
}

#[cfg(any(target_os = "windows", test))]
fn build_toast_xml(notification: &Notification) -> String {
    let mut xml = String::from("<toast><visual><binding template=\"ToastGeneric\"><text>");
    push_xml_escaped(&mut xml, &notification.title);
    xml.push_str("</text>");
    if let Some(body) = &notification.body {
        if !body.is_empty() {
            xml.push_str("<text>");
            push_xml_escaped(&mut xml, body);
            xml.push_str("</text>");
        }
    }
    xml.push_str("</binding></visual></toast>");
    xml
}

#[cfg(any(target_os = "windows", test))]
fn push_xml_escaped(out: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
}

#[cfg(target_os = "windows")]
mod win {
    use super::{build_toast_xml, invalid_request, Notification, NotificationError};
    use std::ffi::c_void;
    use std::ptr::null_mut;

    use windows_sys::core::{GUID, HRESULT};
    use windows_sys::Win32::Foundation::RPC_E_CHANGED_MODE;

    type HString = *mut c_void;

    const RO_INIT_MULTITHREADED: i32 = 1;

    const CLASS_TOAST_MANAGER: &str = "Windows.UI.Notifications.ToastNotificationManager";
    const CLASS_TOAST_NOTIFICATION: &str = "Windows.UI.Notifications.ToastNotification";
    const CLASS_XML_DOCUMENT: &str = "Windows.Data.Xml.Dom.XmlDocument";

    const IID_ACTIVATION_FACTORY: GUID = GUID::from_u128(0x00000035_0000_0000_c000_000000000046);
    const IID_TOAST_MANAGER_STATICS: GUID = GUID::from_u128(0x50ac103f_d235_4598_bbef_98fe4d1a3ad4);
    const IID_TOAST_NOTIFICATION_FACTORY: GUID =
        GUID::from_u128(0x04124b20_82c6_4229_b109_fd9ed4662b53);
    const IID_XML_DOCUMENT: GUID = GUID::from_u128(0xf7f3a506_1e87_42d6_bcfb_b8c809fa5494);
    const IID_XML_DOCUMENT_IO: GUID = GUID::from_u128(0x6cd0e74e_ee65_4489_9ebf_ca43e87ba637);

    // windows-sys 0.59 不导出 WinRT 激活函数（它们位于 combase.dll）。
    // MSVC 目标使用 raw-dylib 避免依赖 Windows SDK 的 import library；
    // 其他 Windows 目标回退到常规 `#[link]`。
    #[cfg_attr(
        target_env = "msvc",
        link(name = "combase", kind = "raw-dylib", modifiers = "+verbatim")
    )]
    #[cfg_attr(not(target_env = "msvc"), link(name = "combase"))]
    extern "system" {
        fn RoInitialize(init_type: i32) -> HRESULT;
        fn RoUninitialize();
        fn RoGetActivationFactory(
            class_id: HString,
            iid: *const GUID,
            factory: *mut *mut c_void,
        ) -> HRESULT;
        fn WindowsCreateString(source: *const u16, length: u32, string: *mut HString) -> HRESULT;
        fn WindowsDeleteString(string: HString) -> HRESULT;
    }

    type QueryInterfaceFn =
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT;
    type AddRefFn = unsafe extern "system" fn(*mut c_void) -> u32;
    type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;

    // WinRT IInspectable 基接口。字段顺序必须与 Windows SDK 一致。
    #[repr(C)]
    struct IInspectableVtbl {
        query_interface: QueryInterfaceFn,
        add_ref: AddRefFn,
        release: ReleaseFn,
        get_iids: unsafe extern "system" fn(*mut c_void, *mut u32, *mut *mut GUID) -> HRESULT,
        get_runtime_class_name: unsafe extern "system" fn(*mut c_void, *mut HString) -> HRESULT,
        get_trust_level: unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT,
    }

    #[repr(C)]
    struct IActivationFactoryVtbl {
        base: IInspectableVtbl,
        activate_instance: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    }

    #[repr(C)]
    struct IToastNotificationManagerStaticsVtbl {
        base: IInspectableVtbl,
        create_toast_notifier: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
        create_toast_notifier_with_id:
            unsafe extern "system" fn(*mut c_void, HString, *mut *mut c_void) -> HRESULT,
        get_template_content:
            unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> HRESULT,
    }

    #[repr(C)]
    struct IToastNotifierVtbl {
        base: IInspectableVtbl,
        show: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
        hide: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
        setting: unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT,
        add_to_schedule: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
        remove_from_schedule: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
        get_scheduled_toast_notifications:
            unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    }

    #[repr(C)]
    struct IToastNotificationFactoryVtbl {
        base: IInspectableVtbl,
        create_toast_notification:
            unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT,
    }

    #[repr(C)]
    struct IXmlDocumentIoVtbl {
        base: IInspectableVtbl,
        load_xml: unsafe extern "system" fn(*mut c_void, HString) -> HRESULT,
        load_xml_with_settings:
            unsafe extern "system" fn(*mut c_void, HString, *mut c_void) -> HRESULT,
        save_to_file_async:
            unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT,
    }

    /// 从 WinRT 对象首字段读取 vtable。
    ///
    /// 调用方必须保证对象类型与 `T` 的字段顺序一致。
    unsafe fn vtbl<T>(object: *mut c_void) -> &'static T {
        &*(*(object as *mut *const T))
    }

    struct OwnedHString(HString);

    impl OwnedHString {
        fn new(text: &str) -> Result<Self, NotificationError> {
            let wide: Vec<u16> = text.encode_utf16().collect();
            let len = u32::try_from(wide.len()).map_err(|_| invalid_request("通知文本过长"))?;
            let mut raw: HString = null_mut();
            // SAFETY: wide 在调用期间有效；WindowsCreateString 会复制内容。
            let hr = unsafe { WindowsCreateString(wide.as_ptr(), len, &mut raw) };
            if hr < 0 {
                return Err(platform_error("WindowsCreateString", hr));
            }
            Ok(Self(raw))
        }

        fn raw(&self) -> HString {
            self.0
        }
    }

    impl Drop for OwnedHString {
        fn drop(&mut self) {
            // SAFETY: 只有 WindowsCreateString 成功后才构造本类型，所有权唯一。
            unsafe {
                WindowsDeleteString(self.0);
            }
        }
    }

    struct WinRtPtr(*mut c_void);

    impl WinRtPtr {
        unsafe fn from_raw(ptr: *mut c_void) -> Option<Self> {
            (!ptr.is_null()).then_some(Self(ptr))
        }

        fn as_ptr(&self) -> *mut c_void {
            self.0
        }

        fn query_interface(&self, iid: &GUID) -> Result<Self, NotificationError> {
            let table = unsafe { vtbl::<IInspectableVtbl>(self.0) };
            let mut raw = null_mut();
            // SAFETY: self.0 是存活的 WinRT 对象；iid 与输出指针有效。
            let hr = unsafe { (table.query_interface)(self.0, iid, &mut raw) };
            if hr < 0 {
                return Err(platform_error("IUnknown::QueryInterface", hr));
            }
            unsafe { Self::from_raw(raw) }.ok_or(NotificationError::InvalidResult(
                "QueryInterface 返回空接口指针",
            ))
        }
    }

    impl Drop for WinRtPtr {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: 指针来自 WinRT 工厂且所有权唯一，只 Release 一次。
                unsafe {
                    (vtbl::<IInspectableVtbl>(self.0).release)(self.0);
                }
            }
        }
    }

    pub(super) struct WinRtApartment {
        uninitialize: bool,
    }

    impl WinRtApartment {
        pub(super) fn initialize() -> Result<Self, NotificationError> {
            // SAFETY: RoInitialize 不接受指针参数；常量合法。
            let hr = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
            if hr >= 0 {
                Ok(Self { uninitialize: true })
            } else if hr == RPC_E_CHANGED_MODE {
                // 线程已在其他 COM apartment（例如已初始化 STA 的 UI 线程）。
                // 继续复用现有 apartment，但不得调用 RoUninitialize。
                Ok(Self {
                    uninitialize: false,
                })
            } else {
                Err(platform_error("RoInitialize", hr))
            }
        }
    }

    impl Drop for WinRtApartment {
        fn drop(&mut self) {
            if self.uninitialize {
                // SAFETY: 只有 RoInitialize 成功（含 S_FALSE）时才设置该标志。
                unsafe { RoUninitialize() };
            }
        }
    }

    pub(super) struct PreparedToast {
        notifier: WinRtPtr,
        toast: WinRtPtr,
        // 必须先释放 WinRT 对象，再反初始化 apartment：字段按声明顺序析构。
        _apartment: WinRtApartment,
    }

    pub(super) fn show(notification: &Notification) -> Result<(), NotificationError> {
        prepare(notification)?.show()
    }

    pub(super) fn prepare(notification: &Notification) -> Result<PreparedToast, NotificationError> {
        let apartment = WinRtApartment::initialize()?;
        let notifier = create_notifier(notification)?;
        let xml_document = create_xml_document(&build_toast_xml(notification))?;
        let toast = create_toast_notification(&xml_document)?;
        Ok(PreparedToast {
            notifier,
            toast,
            _apartment: apartment,
        })
    }

    fn create_notifier(notification: &Notification) -> Result<WinRtPtr, NotificationError> {
        let manager = activation_factory(CLASS_TOAST_MANAGER, &IID_TOAST_MANAGER_STATICS)?;
        let table = unsafe { vtbl::<IToastNotificationManagerStaticsVtbl>(manager.as_ptr()) };
        let mut raw = null_mut();
        let (operation, hr) = if let Some(app_id) = &notification.app_id {
            let app_id = OwnedHString::new(app_id)?;
            // SAFETY: manager 是存活的静态工厂；app_id 是有效 HSTRING。
            let hr = unsafe {
                (table.create_toast_notifier_with_id)(manager.as_ptr(), app_id.raw(), &mut raw)
            };
            (
                "IToastNotificationManagerStatics::CreateToastNotifierWithId",
                hr,
            )
        } else {
            // SAFETY: manager 是存活的静态工厂。
            let hr = unsafe { (table.create_toast_notifier)(manager.as_ptr(), &mut raw) };
            ("IToastNotificationManagerStatics::CreateToastNotifier", hr)
        };
        if hr < 0 {
            return Err(platform_error(operation, hr));
        }
        unsafe { WinRtPtr::from_raw(raw) }
            .ok_or(NotificationError::InvalidResult("IToastNotifier 指针为空"))
    }

    fn create_xml_document(xml: &str) -> Result<WinRtPtr, NotificationError> {
        let factory = activation_factory(CLASS_XML_DOCUMENT, &IID_ACTIVATION_FACTORY)?;
        let table = unsafe { vtbl::<IActivationFactoryVtbl>(factory.as_ptr()) };
        let mut raw = null_mut();
        // SAFETY: factory 是存活的 IActivationFactory。
        let hr = unsafe { (table.activate_instance)(factory.as_ptr(), &mut raw) };
        if hr < 0 {
            return Err(platform_error("IActivationFactory::ActivateInstance", hr));
        }
        let document = unsafe { WinRtPtr::from_raw(raw) }
            .ok_or(NotificationError::InvalidResult("IXmlDocument 指针为空"))?;

        let io = document.query_interface(&IID_XML_DOCUMENT_IO)?;
        let xml = OwnedHString::new(xml)?;
        let io_table = unsafe { vtbl::<IXmlDocumentIoVtbl>(io.as_ptr()) };
        // SAFETY: io 是存活的 IXmlDocumentIO；xml 是有效 HSTRING。
        let hr = unsafe { (io_table.load_xml)(io.as_ptr(), xml.raw()) };
        if hr < 0 {
            return Err(platform_error("IXmlDocumentIO::LoadXml", hr));
        }
        document.query_interface(&IID_XML_DOCUMENT)
    }

    fn create_toast_notification(xml_document: &WinRtPtr) -> Result<WinRtPtr, NotificationError> {
        let factory =
            activation_factory(CLASS_TOAST_NOTIFICATION, &IID_TOAST_NOTIFICATION_FACTORY)?;
        let table = unsafe { vtbl::<IToastNotificationFactoryVtbl>(factory.as_ptr()) };
        let mut raw = null_mut();
        // SAFETY: factory 与 xml_document 都是存活对象。
        let hr = unsafe {
            (table.create_toast_notification)(factory.as_ptr(), xml_document.as_ptr(), &mut raw)
        };
        if hr < 0 {
            return Err(platform_error(
                "IToastNotificationFactory::CreateToastNotification",
                hr,
            ));
        }
        unsafe { WinRtPtr::from_raw(raw) }.ok_or(NotificationError::InvalidResult(
            "IToastNotification 指针为空",
        ))
    }

    fn activation_factory(class_name: &str, iid: &GUID) -> Result<WinRtPtr, NotificationError> {
        let name = OwnedHString::new(class_name)?;
        let mut raw = null_mut();
        // SAFETY: name 是有效 HSTRING；iid 与输出指针有效。
        let hr = unsafe { RoGetActivationFactory(name.raw(), iid, &mut raw) };
        if hr < 0 {
            return Err(platform_error("RoGetActivationFactory", hr));
        }
        unsafe { WinRtPtr::from_raw(raw) }
            .ok_or(NotificationError::InvalidResult("WinRT 工厂指针为空"))
    }

    fn platform_error(operation: &'static str, hresult: HRESULT) -> NotificationError {
        NotificationError::Platform { operation, hresult }
    }

    impl PreparedToast {
        fn show(self) -> Result<(), NotificationError> {
            let table = unsafe { vtbl::<IToastNotifierVtbl>(self.notifier.as_ptr()) };
            // SAFETY: notifier 与 toast 都是存活对象，且本方法独占 self。
            let hr = unsafe { (table.show)(self.notifier.as_ptr(), self.toast.as_ptr()) };
            if hr < 0 {
                return Err(platform_error("IToastNotifier::Show", hr));
            }
            Ok(())
        }

        #[cfg(test)]
        pub(super) fn is_ready_for_test(&self) -> bool {
            !self.notifier.as_ptr().is_null() && !self.toast.as_ptr().is_null()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{build_toast_xml, Notification, NotificationError};

    #[test]
    fn new_records_title_and_optional_fields() {
        let notification = Notification::new("构建完成");
        assert_eq!(notification.title, "构建完成");
        assert_eq!(notification.body, None);
        assert_eq!(notification.app_id, None);

        let configured = notification.body("3 个警告").app_id("901548.Y901.Example");
        assert_eq!(configured.title, "构建完成");
        assert_eq!(configured.body.as_deref(), Some("3 个警告"));
        assert_eq!(configured.app_id.as_deref(), Some("901548.Y901.Example"));
    }

    #[test]
    fn title_must_not_be_empty() {
        for title in ["", "   ", "\t\n"] {
            let notification = Notification::new(title);
            assert!(
                matches!(
                    notification.validate(),
                    Err(NotificationError::InvalidRequest(_))
                ),
                "空白标题应被拒绝：{title:?}"
            );
        }
        assert!(Notification::new("ok").validate().is_ok());
    }

    #[test]
    fn text_fields_reject_control_characters() {
        let bad_title = Notification::new("bad\u{0001}title");
        assert!(matches!(
            bad_title.validate(),
            Err(NotificationError::InvalidRequest(_))
        ));

        let bad_body = Notification::new("title").body("bad\0body");
        assert!(matches!(
            bad_body.validate(),
            Err(NotificationError::InvalidRequest(_))
        ));

        let noncharacter = Notification::new("bad\u{FFFE}");
        assert!(matches!(
            noncharacter.validate(),
            Err(NotificationError::InvalidRequest(_))
        ));
    }

    #[test]
    fn text_fields_allow_tabs_newlines_and_unicode() {
        let notification = Notification::new("构建 🚀\n第二行").body("Tab\there & <ok> \u{00E9}");
        assert!(notification.validate().is_ok());
    }

    #[test]
    fn app_id_validation_matches_windows_limits() {
        let empty = Notification::new("title").app_id("   ");
        assert!(matches!(
            empty.validate(),
            Err(NotificationError::InvalidRequest(_))
        ));

        let control = Notification::new("title").app_id("bad\u{0007}id");
        assert!(matches!(
            control.validate(),
            Err(NotificationError::InvalidRequest(_))
        ));

        let too_long = Notification::new("title").app_id("a".repeat(129));
        assert!(matches!(
            too_long.validate(),
            Err(NotificationError::InvalidRequest(_))
        ));

        let max = Notification::new("title").app_id("a".repeat(128));
        assert!(max.validate().is_ok());
    }

    #[test]
    fn toast_xml_has_expected_structure_and_escaping() {
        let notification = Notification::new("A & B <tag>").body("x \"y\" 'z'");
        assert_eq!(
            build_toast_xml(&notification),
            concat!(
                "<toast><visual><binding template=\"ToastGeneric\">",
                "<text>A &amp; B &lt;tag&gt;</text>",
                "<text>x &quot;y&quot; &apos;z&apos;</text>",
                "</binding></visual></toast>"
            )
        );
    }

    #[test]
    fn empty_body_is_omitted_from_toast_xml() {
        let notification = Notification::new("Title").body("");
        assert_eq!(
            build_toast_xml(&notification),
            concat!(
                "<toast><visual><binding template=\"ToastGeneric\">",
                "<text>Title</text>",
                "</binding></visual></toast>"
            )
        );
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn show_is_explicitly_unsupported_off_windows() {
        let result = Notification::new("title").show();
        assert_eq!(result, Err(NotificationError::Unsupported));
    }

    #[cfg(target_os = "windows")]
    mod windows {
        use super::super::win;
        use super::super::Notification;

        #[test]
        fn winrt_apartment_initializes_on_a_fresh_thread() {
            std::thread::spawn(|| {
                let apartment = win::WinRtApartment::initialize()
                    .expect("fresh thread should initialize WinRT");
                drop(apartment);
            })
            .join()
            .expect("WinRT initialization test thread should not panic");
        }

        #[test]
        fn toast_pipeline_prepares_with_explicit_app_id() {
            let notification = Notification::new("构建 & <完成>")
                .body("正文 \"引号\" 🚀")
                .app_id("901548.Y901.Tests");
            let prepared =
                win::prepare(&notification).expect("toast objects should be constructed");
            assert!(prepared.is_ready_for_test());
        }
    }
}
