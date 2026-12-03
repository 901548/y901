//! 动态加载 Xlib + EGL + GLESv2。
//!
//! 这里不链接任何开发包、不生成 C 绑定、不编译 C 源码：
//! 运行时从系统已有的 `libX11.so.6` / `libEGL.so.1` / `libGLESv2.so.2`
//! 取符号。缺库、缺 EGL 配置、驱动拒绝创建上下文时，调用方静默回退到
//! `SoftBackend + MIT-SHM`，应用仍然可以启动。

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_ulong, c_void};
use std::sync::Once;

#[link(name = "dl")]
extern "C" {
    fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlerror() -> *mut c_char;
}

const RTLD_NOW: c_int = 2;

/// 一个运行时打开的共享库。
///
/// 句柄故意**不 `dlclose`**：Mesa/GLES 驱动会注册进程级与 TLS 清理器，
/// 在窗口仍可能创建/销毁的进程中卸载图形库，退出阶段可能踩到已卸载代码。
/// 图形栈的标准做法是让动态库随进程退出；每个进程只保留 3 个句柄。
struct Library {
    handle: *mut c_void,
    name: String,
}

impl Library {
    fn open(candidates: &[&str]) -> Result<Self, String> {
        let mut last = String::new();
        for name in candidates {
            let Ok(c_name) = CString::new(*name) else {
                continue;
            };
            // SAFETY: c_name 以 NUL 结尾；RTLD_NOW 只要求立即解析符号。
            let handle = unsafe { dlopen(c_name.as_ptr(), RTLD_NOW) };
            if !handle.is_null() {
                return Ok(Self {
                    handle,
                    name: (*name).to_string(),
                });
            }
            last = dlerror_text();
        }
        Err(if last.is_empty() {
            format!("找不到动态库：{}", candidates.join(" / "))
        } else {
            last
        })
    }

    fn symbol<T: Copy>(&self, name: &str) -> Result<T, String> {
        let c_name = CString::new(name).map_err(|_| format!("符号名含 NUL：{name}"))?;
        // 先清空线程局部错误，避免把上一次 dlsym 的错误误算到本次。
        // SAFETY: dlerror 返回内部字符串指针，无所有权转移。
        unsafe {
            let _ = dlerror();
        }
        // SAFETY: handle 由 dlopen 返回且本对象存活；c_name 以 NUL 结尾。
        let ptr = unsafe { dlsym(self.handle, c_name.as_ptr()) };
        if ptr.is_null() {
            let detail = dlerror_text();
            return Err(if detail.is_empty() {
                format!("{} 缺少符号 {name}", self.name)
            } else {
                format!("{} 缺少符号 {name}：{detail}", self.name)
            });
        }
        // SAFETY: 调用方用具体函数指针类型实例化 T；POSIX 保证 dlsym
        // 返回的地址可转换为该函数指针。指针与 T 的尺寸相同。
        Ok(unsafe { std::mem::transmute_copy(&ptr) })
    }
}

fn dlerror_text() -> String {
    // SAFETY: dlerror 返回库内部维护的 NUL 结尾字符串；立即拷贝，不保留指针。
    unsafe {
        let ptr = dlerror();
        if ptr.is_null() {
            String::new()
        } else {
            CStr::from_ptr(ptr).to_string_lossy().into_owned()
        }
    }
}

type XDisplay = *mut c_void;
type XErrorEvent = *mut c_void;
type XErrorHandler = Option<unsafe extern "C" fn(XDisplay, XErrorEvent) -> c_int>;
type XOpenDisplayFn = unsafe extern "C" fn(*const c_char) -> XDisplay;
type XCloseDisplayFn = unsafe extern "C" fn(XDisplay) -> c_int;
type XInitThreadsFn = unsafe extern "C" fn() -> c_int;
type XSetErrorHandlerFn = unsafe extern "C" fn(XErrorHandler) -> XErrorHandler;

unsafe extern "C" fn ignore_x_error(_display: XDisplay, _event: XErrorEvent) -> c_int {
    // EGL 选错 visual / 窗口刚销毁时，Xlib 的默认处理会打印并退出进程。
    // 这里只用于 GPU 探测；失败由 EGL 返回值判定，不能让应用直接退出。
    0
}

/// 一条仅供 EGL 使用的 Xlib 连接。
struct XlibDisplay {
    _lib: Library,
    display: XDisplay,
    close_display: XCloseDisplayFn,
    set_error_handler: XSetErrorHandlerFn,
}

impl XlibDisplay {
    fn open(name: &str) -> Result<Self, String> {
        let xlib = Library::open(&["libX11.so.6", "libX11.so"])?;
        let open_display: XOpenDisplayFn = xlib.symbol("XOpenDisplay")?;
        let close_display: XCloseDisplayFn = xlib.symbol("XCloseDisplay")?;
        let init_threads: XInitThreadsFn = xlib.symbol("XInitThreads")?;
        let set_error_handler: XSetErrorHandlerFn = xlib.symbol("XSetErrorHandler")?;

        static INIT: Once = Once::new();
        INIT.call_once(|| {
            // SAFETY: 在第一次 Xlib 调用前初始化线程支持。失败不影响单线程
            // 窗口；EGL/Xlib 调用仍可由当前线程完成。错误处理器**不在这里**
            // 全局安装：它由 `suppress_errors` 在 EGL 探测期间临时替换并在
            // 离开作用域后恢复，避免影响同进程其它 Xlib 使用者。
            unsafe {
                let _ = init_threads();
            }
        });

        let c_name = CString::new(name).map_err(|_| "DISPLAY 含 NUL".to_string())?;
        // SAFETY: c_name 是有效 NUL 结尾字符串，XOpenDisplay 只借用它。
        let display = unsafe { open_display(c_name.as_ptr()) };
        if display.is_null() {
            return Err(format!("XOpenDisplay({name}) 失败"));
        }
        Ok(Self {
            _lib: xlib,
            display,
            close_display,
            set_error_handler,
        })
    }

    /// 在 EGL 探测期间临时吞掉 Xlib 协议错误，离开作用域后恢复原处理器。
    ///
    /// 不能像早期草稿那样进程级永久安装：本项目还有纯 Rust 的 X11 协议连接，
    /// 其它使用 Xlib 的库也会受影响。EGL 尝试失败靠返回值判断，不需要把
    /// “某次 BadMatch 被吞掉”的状态泄漏到后续调用。
    fn suppress_errors(&self) -> XErrorGuard {
        // SAFETY: 安装的是本文件内有效、无捕获的 C ABI 函数；返回值是旧处理器。
        let previous = unsafe { (self.set_error_handler)(Some(ignore_x_error)) };
        XErrorGuard {
            set_error_handler: self.set_error_handler,
            previous,
        }
    }
}

impl Drop for XlibDisplay {
    fn drop(&mut self) {
        if !self.display.is_null() {
            // SAFETY: display 来自 XOpenDisplay，本对象独占所有权。
            unsafe {
                (self.close_display)(self.display);
            }
        }
    }
}

struct XErrorGuard {
    set_error_handler: XSetErrorHandlerFn,
    previous: XErrorHandler,
}

impl Drop for XErrorGuard {
    fn drop(&mut self) {
        // SAFETY: 恢复安装前的 Xlib 全局错误处理器。
        unsafe {
            (self.set_error_handler)(self.previous);
        }
    }
}

type EGLDisplay = *mut c_void;
type EGLConfig = *mut c_void;
type EGLSurface = *mut c_void;
type EGLContext = *mut c_void;
type EGLBoolean = u32;
type EGLEnum = u32;
type EGLint = i32;

type EglGetDisplayFn = unsafe extern "C" fn(XDisplay) -> EGLDisplay;
type EglInitializeFn = unsafe extern "C" fn(EGLDisplay, *mut EGLint, *mut EGLint) -> EGLBoolean;
type EglTerminateFn = unsafe extern "C" fn(EGLDisplay) -> EGLBoolean;
type EglGetConfigsFn =
    unsafe extern "C" fn(EGLDisplay, *mut EGLConfig, EGLint, *mut EGLint) -> EGLBoolean;
type EglGetConfigAttribFn =
    unsafe extern "C" fn(EGLDisplay, EGLConfig, EGLint, *mut EGLint) -> EGLBoolean;
type EglBindApiFn = unsafe extern "C" fn(EGLEnum) -> EGLBoolean;
type EglCreateContextFn =
    unsafe extern "C" fn(EGLDisplay, EGLConfig, EGLContext, *const EGLint) -> EGLContext;
type EglDestroyContextFn = unsafe extern "C" fn(EGLDisplay, EGLContext) -> EGLBoolean;
type EglCreateWindowSurfaceFn =
    unsafe extern "C" fn(EGLDisplay, EGLConfig, c_ulong, *const EGLint) -> EGLSurface;
type EglDestroySurfaceFn = unsafe extern "C" fn(EGLDisplay, EGLSurface) -> EGLBoolean;
type EglMakeCurrentFn =
    unsafe extern "C" fn(EGLDisplay, EGLSurface, EGLSurface, EGLContext) -> EGLBoolean;
type EglSwapBuffersFn = unsafe extern "C" fn(EGLDisplay, EGLSurface) -> EGLBoolean;
type EglSwapIntervalFn = unsafe extern "C" fn(EGLDisplay, EGLint) -> EGLBoolean;
type EglGetErrorFn = unsafe extern "C" fn() -> EGLint;
type EglGetProcAddressFn = unsafe extern "C" fn(*const c_char) -> *mut c_void;
type EglReleaseThreadFn = unsafe extern "C" fn() -> EGLBoolean;

const EGL_NONE: EGLint = 0x3038;
const EGL_TRUE: EGLBoolean = 1;
const EGL_OPENGL_ES_API: EGLEnum = 0x30A0;
const EGL_CONTEXT_CLIENT_VERSION: EGLint = 0x3098;
const EGL_NATIVE_VISUAL_ID: EGLint = 0x302E;
const EGL_SURFACE_TYPE: EGLint = 0x3033;
const EGL_RENDERABLE_TYPE: EGLint = 0x3040;
const EGL_RED_SIZE: EGLint = 0x3024;
const EGL_GREEN_SIZE: EGLint = 0x3023;
const EGL_BLUE_SIZE: EGLint = 0x3022;
const EGL_ALPHA_SIZE: EGLint = 0x3021;
const EGL_DEPTH_SIZE: EGLint = 0x3025;
const EGL_WINDOW_BIT: EGLint = 0x0004;
const EGL_OPENGL_ES3_BIT: EGLint = 0x0040;

struct EglApi {
    _lib: Library,
    get_display: EglGetDisplayFn,
    initialize: EglInitializeFn,
    terminate: EglTerminateFn,
    get_configs: EglGetConfigsFn,
    get_config_attrib: EglGetConfigAttribFn,
    bind_api: EglBindApiFn,
    create_context: EglCreateContextFn,
    destroy_context: EglDestroyContextFn,
    create_window_surface: EglCreateWindowSurfaceFn,
    destroy_surface: EglDestroySurfaceFn,
    make_current: EglMakeCurrentFn,
    swap_buffers: EglSwapBuffersFn,
    swap_interval: EglSwapIntervalFn,
    get_error: EglGetErrorFn,
    get_proc_address: EglGetProcAddressFn,
    /// EGL 1.4+；旧驱动可能没有导出，缺失时退回显式解绑路径。
    release_thread: Option<EglReleaseThreadFn>,
}

impl EglApi {
    fn load() -> Result<Self, String> {
        let lib = Library::open(&["libEGL.so.1", "libEGL.so"])?;
        Ok(Self {
            get_display: lib.symbol("eglGetDisplay")?,
            initialize: lib.symbol("eglInitialize")?,
            terminate: lib.symbol("eglTerminate")?,
            get_configs: lib.symbol("eglGetConfigs")?,
            get_config_attrib: lib.symbol("eglGetConfigAttrib")?,
            bind_api: lib.symbol("eglBindAPI")?,
            create_context: lib.symbol("eglCreateContext")?,
            destroy_context: lib.symbol("eglDestroyContext")?,
            create_window_surface: lib.symbol("eglCreateWindowSurface")?,
            destroy_surface: lib.symbol("eglDestroySurface")?,
            make_current: lib.symbol("eglMakeCurrent")?,
            swap_buffers: lib.symbol("eglSwapBuffers")?,
            swap_interval: lib.symbol("eglSwapInterval")?,
            get_error: lib.symbol("eglGetError")?,
            get_proc_address: lib.symbol("eglGetProcAddress")?,
            release_thread: lib.symbol("eglReleaseThread").ok(),
            _lib: lib,
        })
    }
}

/// 一个当前线程可用的 EGL/GLES 上下文。
pub(crate) struct EglContext {
    xlib: XlibDisplay,
    egl: EglApi,
    gles: Library,
    display: EGLDisplay,
    config: EGLConfig,
    context: EGLContext,
    surface: EGLSurface,
    window: c_ulong,
    surface_size: (u32, u32),
    version: String,
}

impl EglContext {
    pub(crate) fn new(
        display_name: &str,
        window: u32,
        visual_id: u32,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let xlib = XlibDisplay::open(display_name)?;
        let _x_errors = xlib.suppress_errors();
        let egl = EglApi::load()?;

        // SAFETY: xlib.display 来自 XOpenDisplay 且存活至本函数返回。
        let display = unsafe { (egl.get_display)(xlib.display) };
        if display.is_null() {
            return Err("eglGetDisplay 返回 EGL_NO_DISPLAY".to_string());
        }
        let mut major = 0;
        let mut minor = 0;
        // SAFETY: display 有效；major/minor 是本地可写整数。
        if unsafe { (egl.initialize)(display, &mut major, &mut minor) } != EGL_TRUE {
            return Err(format!(
                "eglInitialize 失败（{}）",
                egl_error_name(unsafe { (egl.get_error)() })
            ));
        }
        let version = format!("{major}.{minor}");

        let config = match choose_config(&egl, display, visual_id) {
            Ok(config) => config,
            Err(error) => {
                // SAFETY: display 已初始化，本路径尚未创建 context/surface。
                unsafe {
                    (egl.terminate)(display);
                }
                return Err(error);
            }
        };

        // SAFETY: 标准 EGL API 调用，参数均为有效句柄。
        if unsafe { (egl.bind_api)(EGL_OPENGL_ES_API) } != EGL_TRUE {
            let code = unsafe { (egl.get_error)() };
            unsafe {
                (egl.terminate)(display);
            }
            return Err(format!(
                "eglBindAPI(OpenGL ES) 失败：{}",
                egl_error_name(code)
            ));
        }

        let context_attrs = [EGL_CONTEXT_CLIENT_VERSION, 3, EGL_NONE];
        let context = unsafe {
            (egl.create_context)(
                display,
                config,
                std::ptr::null_mut(),
                context_attrs.as_ptr(),
            )
        };
        if context.is_null() {
            let code = unsafe { (egl.get_error)() };
            unsafe {
                (egl.terminate)(display);
            }
            return Err(format!(
                "eglCreateContext(ES3) 失败：{}",
                egl_error_name(code)
            ));
        }

        let surface_attrs = [EGL_NONE];
        let surface = unsafe {
            (egl.create_window_surface)(display, config, window as c_ulong, surface_attrs.as_ptr())
        };
        if surface.is_null() {
            let code = unsafe { (egl.get_error)() };
            unsafe {
                (egl.destroy_context)(display, context);
                (egl.terminate)(display);
            }
            return Err(format!(
                "eglCreateWindowSurface(X11 window {window:#x}) 失败：{}",
                egl_error_name(code)
            ));
        }

        if unsafe { (egl.make_current)(display, surface, surface, context) } != EGL_TRUE {
            let code = unsafe { (egl.get_error)() };
            unsafe {
                (egl.destroy_surface)(display, surface);
                (egl.destroy_context)(display, context);
                (egl.terminate)(display);
            }
            return Err(format!("eglMakeCurrent 失败：{}", egl_error_name(code)));
        }
        // 失败不影响正确性：只是可能多一帧延迟。
        unsafe {
            (egl.swap_interval)(display, 1);
        }

        let gles = match Library::open(&["libGLESv2.so.2", "libGLESv2.so"]) {
            Ok(gles) => gles,
            Err(error) => {
                // SAFETY: 上下文/surface/display 都已创建且尚未交付给调用方。
                unsafe {
                    (egl.make_current)(
                        display,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    );
                    (egl.destroy_surface)(display, surface);
                    (egl.destroy_context)(display, context);
                    (egl.terminate)(display);
                }
                return Err(error);
            }
        };
        Ok(Self {
            xlib,
            egl,
            gles,
            display,
            config,
            context,
            surface,
            window: window as c_ulong,
            surface_size: (width.max(1), height.max(1)),
            version,
        })
    }

    pub(crate) fn egl_version(&self) -> &str {
        &self.version
    }

    pub(crate) fn gl_symbol<T: Copy>(&self, name: &str) -> Result<T, String> {
        if let Ok(symbol) = self.gles.symbol::<T>(name) {
            return Ok(symbol);
        }
        let c_name = CString::new(name).map_err(|_| format!("符号名含 NUL：{name}"))?;
        // SAFETY: EGL 当前 context 可用；getProcAddress 返回函数地址或 NULL。
        let ptr = unsafe { (self.egl.get_proc_address)(c_name.as_ptr()) };
        if ptr.is_null() {
            return Err(format!("EGL/GLES 找不到符号 {name}"));
        }
        // SAFETY: 同 dlsym；调用方保证 T 是对应函数指针类型。
        Ok(unsafe { std::mem::transmute_copy(&ptr) })
    }

    /// 按 X11 新客户区尺寸重建 window surface。
    ///
    /// EGL 没有“resize surface”调用；X11 window surface 创建后不会自动跟随
    /// `ConfigureWindow`（实测 Xvfb/llvmpipe 会保持旧尺寸，swap 后新区域为空）。
    /// X11 的同一个 drawable 不能同时挂两个 window surface（会回
    /// `EGL_BAD_ALLOC`），因此先销毁旧 surface，再建新 surface 并重新 current。
    /// 销毁当前 surface 本身会解除绑定；中间态只持续在同一个线程内的几条 EGL 调用。
    pub(crate) fn resize_surface(&mut self, width: u32, height: u32) -> Result<(), String> {
        let size = (width.max(1), height.max(1));
        if self.surface_size == size {
            return Ok(());
        }
        let old = std::mem::replace(&mut self.surface, std::ptr::null_mut());
        // SAFETY: old 由本对象持有，尚未销毁。
        unsafe {
            (self.egl.destroy_surface)(self.display, old);
        }
        let attrs = [EGL_NONE];
        // SAFETY: display/config/window 由本对象持有；attrs 以 EGL_NONE 结尾。
        let new_surface = unsafe {
            (self.egl.create_window_surface)(self.display, self.config, self.window, attrs.as_ptr())
        };
        if new_surface.is_null() {
            let code = unsafe { (self.egl.get_error)() };
            return Err(format!(
                "eglCreateWindowSurface(resize {}x{}) 失败：{}",
                size.0,
                size.1,
                egl_error_name(code)
            ));
        }
        self.surface = new_surface;
        if unsafe { (self.egl.make_current)(self.display, new_surface, new_surface, self.context) }
            != EGL_TRUE
        {
            let code = unsafe { (self.egl.get_error)() };
            unsafe {
                (self.egl.destroy_surface)(self.display, self.surface);
            }
            self.surface = std::ptr::null_mut();
            return Err(format!(
                "eglMakeCurrent(resize {}x{}) 失败：{}",
                size.0,
                size.1,
                egl_error_name(code)
            ));
        }
        self.surface_size = size;
        Ok(())
    }

    pub(crate) fn swap_buffers(&self) -> Result<(), String> {
        // SAFETY: display/surface 由本对象持有且 current 已绑定。
        if unsafe { (self.egl.swap_buffers)(self.display, self.surface) } == EGL_TRUE {
            Ok(())
        } else {
            let code = unsafe { (self.egl.get_error)() };
            Err(format!("eglSwapBuffers 失败：{}", egl_error_name(code)))
        }
    }

    /// 把本对象的 surface/context 重新绑定到当前线程。
    ///
    /// EGL 的 current 是**线程级**状态；同进程可以同时存在多个窗口，各自持有
    /// 独立 context。创建第二个窗口后，第一个窗口在下一帧提交前必须重新
    /// `eglMakeCurrent`，否则它的绘制会落到第二个窗口的 surface 上。
    pub(crate) fn make_current(&self) -> Result<(), String> {
        if self.surface.is_null() || self.context.is_null() {
            return Err("EGL surface/context 已失效".to_string());
        }
        // SAFETY: display/surface/context 由本对象持有。
        if unsafe {
            (self.egl.make_current)(self.display, self.surface, self.surface, self.context)
        } == EGL_TRUE
        {
            Ok(())
        } else {
            let code = unsafe { (self.egl.get_error)() };
            Err(format!("eglMakeCurrent 失败：{}", egl_error_name(code)))
        }
    }
}

impl Drop for EglContext {
    fn drop(&mut self) {
        // SAFETY: 销毁 surface/context/display；所有句柄都由本对象独占。
        //
        // current 的 surface/context 在 destroy/terminate 后只是“标记删除”，
        // 并不会真正释放；EGL 规范要求由 eglReleaseThread 或
        // eglMakeCurrent(NO_*) 完成删除。缺少这一步会按窗口泄漏 current 资源，
        // 第二个窗口开始出现 EGL_BAD_ALLOC，重复建窗还会在 Mesa 清理路径挂起。
        // releaseThread 只清理本线程的 current 绑定，不改其它线程或全局状态；
        // 放在 terminate 之后、XCloseDisplay 之前，避免在 Xlib 连接关闭后再动
        // EGL 资源。
        unsafe {
            if !self.surface.is_null() {
                (self.egl.destroy_surface)(self.display, self.surface);
            }
            (self.egl.destroy_context)(self.display, self.context);
            (self.egl.terminate)(self.display);
            if let Some(release_thread) = self.egl.release_thread {
                let _ = release_thread();
            } else {
                // EGL 1.4 以下或裁剪驱动没有 releaseThread 时，显式解绑当前线程。
                // 在 terminate 之后调用是规范允许的“完成删除”路径。
                let _ = (self.egl.make_current)(
                    self.display,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
            }
        }
        // 让 Xlib 连接在 EGL 关闭之后再释放（字段声明顺序已经保证，
        // 这里显式引用一次避免未来重排时无声破坏）。
        let _ = self.xlib.display;
    }
}

fn choose_config(egl: &EglApi, display: EGLDisplay, visual_id: u32) -> Result<EGLConfig, String> {
    let mut count = 0;
    // SAFETY: display 已初始化；count 是本地可写整数。
    if unsafe { (egl.get_configs)(display, std::ptr::null_mut(), 0, &mut count) } != EGL_TRUE
        || count <= 0
    {
        let code = unsafe { (egl.get_error)() };
        return Err(format!(
            "eglGetConfigs 没有返回可用配置：{}",
            egl_error_name(code)
        ));
    }
    let mut configs = vec![std::ptr::null_mut(); count as usize];
    // SAFETY: configs 容量为 count，count 指针可写。
    if unsafe { (egl.get_configs)(display, configs.as_mut_ptr(), count, &mut count) } != EGL_TRUE {
        let code = unsafe { (egl.get_error)() };
        return Err(format!(
            "eglGetConfigs 第二次调用失败：{}",
            egl_error_name(code)
        ));
    }
    configs.truncate(count.max(0) as usize);

    let mut best: Option<(EGLConfig, i32, i32, i32, i32, i32, i32)> = None;
    for config in configs {
        let visual = config_attrib(egl, display, config, EGL_NATIVE_VISUAL_ID)?;
        if visual < 0 || visual as u32 != visual_id {
            continue;
        }
        let surface = config_attrib(egl, display, config, EGL_SURFACE_TYPE)?;
        if surface & EGL_WINDOW_BIT == 0 {
            continue;
        }
        let renderable = config_attrib(egl, display, config, EGL_RENDERABLE_TYPE)?;
        if renderable & EGL_OPENGL_ES3_BIT == 0 {
            continue;
        }
        let red = config_attrib(egl, display, config, EGL_RED_SIZE)?;
        let green = config_attrib(egl, display, config, EGL_GREEN_SIZE)?;
        let blue = config_attrib(egl, display, config, EGL_BLUE_SIZE)?;
        let alpha = config_attrib(egl, display, config, EGL_ALPHA_SIZE)?;
        let depth = config_attrib(egl, display, config, EGL_DEPTH_SIZE)?;
        if red < 8 || green < 8 || blue < 8 {
            continue;
        }
        // 与窗口 visual 匹配时不透明窗口通常 alpha=0；仍以颜色位数优先，
        // alpha 只作为次排序，保证 24 位根视觉能拿到 8/8/8 配置。
        let score = red + green + blue + depth;
        if best
            .as_ref()
            .is_none_or(|(_, old_score, _, _, old_alpha, _, _)| {
                score > *old_score
                    || (score == *old_score && alpha.abs_diff(0) < old_alpha.abs_diff(0))
            })
        {
            best = Some((config, score, red, green, blue, alpha, depth));
        }
    }

    best.map(|(config, _, _, _, _, _, _)| config)
        .ok_or_else(|| format!("没有 EGL 配置同时匹配 X11 visual {visual_id:#x} 与 OpenGL ES 3"))
}

fn config_attrib(
    egl: &EglApi,
    display: EGLDisplay,
    config: EGLConfig,
    attr: EGLint,
) -> Result<i32, String> {
    let mut value = 0;
    // SAFETY: display/config 有效；value 是本地可写整数。
    if unsafe { (egl.get_config_attrib)(display, config, attr, &mut value) } == EGL_TRUE {
        Ok(value)
    } else {
        let code = unsafe { (egl.get_error)() };
        Err(format!(
            "eglGetConfigAttrib({attr:#x}) 失败：{}",
            egl_error_name(code)
        ))
    }
}

pub(crate) fn egl_error_name(code: EGLint) -> &'static str {
    match code {
        0x3000 => "EGL_SUCCESS",
        0x3001 => "EGL_NOT_INITIALIZED",
        0x3002 => "EGL_BAD_ACCESS",
        0x3003 => "EGL_BAD_ALLOC",
        0x3004 => "EGL_BAD_ATTRIBUTE",
        0x3005 => "EGL_BAD_CONFIG",
        0x3006 => "EGL_BAD_CONTEXT",
        0x3007 => "EGL_BAD_CURRENT_SURFACE",
        0x3008 => "EGL_BAD_DISPLAY",
        0x3009 => "EGL_BAD_MATCH",
        0x300A => "EGL_BAD_NATIVE_PIXMAP",
        0x300B => "EGL_BAD_NATIVE_WINDOW",
        0x300C => "EGL_BAD_PARAMETER",
        0x300D => "EGL_BAD_SURFACE",
        0x300E => "EGL_CONTEXT_LOST",
        0x300F => "EGL_BAD_STREAM",
        _ => "EGL_UNKNOWN",
    }
}
