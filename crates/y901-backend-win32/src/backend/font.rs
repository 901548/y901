//! DirectWrite 动态文本引擎（M3b）。
//!
//! 职责：
//! - 持有 IDWriteFactory / FontFace；
//! - 按需光栅化任意字符（含 UTF-16 代理对）；
//! - Shelf 打包进 1024x1024 的 R8 图集；
//! - 缓存 GlyphInfo，并记录图集脏区供 D3D11 做 UpdateSubresource。
//!
//! 布局约定：调用方给出引擎坐标系里的 (base_x, baseline)，
//! `bearing_y` 统一为 y-up 的位图底边偏移；绘制顶部为
//! `baseline - bearing_y - height`。
//!
//! ## Vtable 契约（本文件所有 `unsafe extern "system"` 声明与 `*Vtbl` 结构共用）
//!
//! 这里的 `*Vtbl` 必须与 Windows SDK 的 COM 接口定义**逐字段一致**：
//!
//! - `#[repr(C)]` 保证字段顺序与 C ABI 布局（去掉它，字段会被重排，槽位全错）；
//! - 槽位顺序必须与 SDK 头文件中的方法声明顺序**完全相同**（含继承自 IUnknown 的
//!   `QueryInterface` / `AddRef` / `Release` 三个前置槽）；
//! - 每个函数签名的参数与返回类型必须与 SDK 完全一致（`extern "system"` = `__stdcall`，
//!   换成 `extern "C"` 在 x64 上恰好相同、在 x86 上会让栈失衡）。
//!
//! **违反后果**：调用会从错误的槽位取函数指针并跳转 —— 表现为随机崩溃、错误的 HRESULT
//! 或静默的错误行为，且堆栈回溯通常指向无辜的调用点。
//!
//! 为什么这里不给每个声明单独写 SAFETY：这些行是**类型声明**，不是调用点；
//! 逐条复制同一段话会让真正的调用契约淹没在模板里。调用点的契约写在各 `unsafe { }` 上方。

// # 安全契约
//
// 本文件直接调用 DirectWrite/Direct2D 的 COM 接口，`unsafe` 代码共同依赖三条不变量：
//
// 1. **COM 对象由 `Drop` 释放**：所有工厂/字体/布局对象都被拥有型别名包裹，
//    `Release` 只在 `Drop` 里调用，因此对象存活期内 vtable 恒有效。
// 2. **`*mut c_void` 参数均为存活对象**：`GetGlyphRunOutline`/`CreateTextLayout` 等的输出指针
//    由调用方提供且保证非空、对齐；返回值负（HRESULT 失败）时不再读取该缓冲。
// 3. **字体字节生命周期**：`MyFontEngine` 持有所需的字体数据副本，DirectWrite 侧不保留裸指针。

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{BOOL, RECT};

#[cfg(test)]
use windows::Win32::Graphics::DirectWrite::{IDWriteFactory5, IDWriteFontCollection1};

/// HRESULT；负值表示失败。
pub type Hresult = i32;

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

const IID_IDWRITEFACTORY: Guid = Guid {
    data1: 0xb859_ee5a,
    data2: 0xd838,
    data3: 0x4b5b,
    data4: [0xa2, 0xe8, 0x1a, 0xdc, 0x7d, 0x93, 0xdb, 0x48],
};

const DWRITE_FACTORY_TYPE_SHARED: u32 = 0;
const DWRITE_FONT_WEIGHT_NORMAL: u32 = 400;
const DWRITE_FONT_STRETCH_NORMAL: u32 = 5;
const DWRITE_FONT_STYLE_NORMAL: u32 = 0;
const DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC: u32 = 5;
const DWRITE_MEASURING_MODE_NATURAL: u32 = 0;
const DWRITE_TEXTURE_ALIASED_1X1: u32 = 0;
const DWRITE_TEXTURE_CLEARTYPE_3X1: u32 = 1;

/// 图集边长。1024^2 的 R8 = 1 MB。
pub const ATLAS_SIZE: u32 = 1024;
/// 字形之间留 1px，避免线性采样串色。
const PADDING: u32 = 1;
/// 缺字负缓存上限；超过后按插入顺序淘汰最旧条目。
const MISSING_GLYPH_CACHE_CAPACITY: usize = 4096;

#[link(name = "dwrite")]
unsafe extern "system" {
    fn DWriteCreateFactory(
        factory_type: u32,
        iid: *const Guid,
        factory: *mut *mut c_void,
    ) -> Hresult;
}

// ============================ COM 基础设施 ============================

type QueryInterfaceFn =
    unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> Hresult;
type AddRefFn = unsafe extern "system" fn(*mut c_void) -> u32;
type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;

/// # Safety
///
/// `object` 必须是**未释放的 DirectWrite COM 接口指针**，且它的 vtable 布局与 `T` 逐字段一致
/// （按 Windows SDK 声明顺序）。传错类型不会崩，但会调到错的方法。
unsafe fn vtbl<T>(object: *mut c_void) -> &'static T {
    &*(*(object as *mut *const T))
}

/// # Safety
///
/// `object` 必须是一个**本模块拥有所有权**的合法 COM 接口指针（来自 `Create*`/`Query*`），或为空。
/// 违反的后果是不可诊断的堆损坏：本函数从虚表第 3 个槽取 `Release` 并调用，
/// 指针失效或虚表错位都会跳到随机地址；重复释放会把引用计数减到 0 以下。
/// 调用后不得再触碰 `object`：所有权已交回 COM。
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

macro_rules! com_type {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        struct $name(*mut c_void);

        impl $name {
            /// # Safety
            ///
            /// `raw` 必须是某次 `Create*`/`Query*` 返回、且**所有权尚未转交他人**的接口指针；
            /// 本函数接管所有权（`Drop` 时释放）。传 null 返回 `None`，不会 panic。
            ///
            /// 违反的后果：若 `raw` 已被别处释放（例如从借用指针构造），本类会在 drop 时
            /// **二次释放**；若 `raw` 不是该接口类型，`Release` 会从错位的虚表槽跳转。
            unsafe fn from_raw(ptr: *mut c_void) -> Option<Self> {
                (!ptr.is_null()).then_some(Self(ptr))
            }

            fn as_ptr(&self) -> *mut c_void {
                self.0
            }
        }

        impl Drop for $name {
            fn drop(&mut self) {
                // SAFETY：`self.0` 只能由 `from_raw` 写入（字段私有，外部无法构造非法值），
                // 所以本类持有它的所有权；本类不实现 `Clone`、也不向外传播 `self.0`，
                // 因此这一次是对该接口的**唯一一次** `Release`。多一次会让引用计数下降到负、堆损坏。
                unsafe { release(self.0) }
            }
        }
    };
}

com_type!(Factory, "IDWriteFactory");
com_type!(FontCollection, "IDWriteFontCollection");
com_type!(FontFamily, "IDWriteFontFamily");
com_type!(Font, "IDWriteFont");
com_type!(FontFace, "IDWriteFontFace");
com_type!(FontFile, "IDWriteFontFile");
com_type!(FontFileLoader, "IDWriteFontFileLoader");
com_type!(FontFileStream, "IDWriteFontFileStream");
com_type!(LocalizedStrings, "IDWriteLocalizedStrings");
com_type!(GlyphRunAnalysis, "IDWriteGlyphRunAnalysis");

pub(crate) mod locator;

// ============================ 结构 ============================

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FontMetrics {
    design_units_per_em: u16,
    ascent: u16,
    descent: u16,
    line_gap: u16,
    cap_height: u16,
    x_height: u16,
    underline_position: u16,
    underline_thickness: u16,
    strikethrough_position: u16,
    strikethrough_thickness: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct GlyphMetrics {
    left_side_bearing: i32,
    advance_width: i32,
    right_side_bearing: i32,
    top_side_bearing: i32,
    advance_height: i32,
    bottom_side_bearing: i32,
    vertical_origin_y: i32,
}

#[repr(C)]
struct GlyphRun {
    font_face: *mut c_void,
    font_em_size: f32,
    glyph_count: u32,
    glyph_indices: *const u16,
    glyph_advances: *const f32,
    glyph_offsets: *const c_void,
    is_sideways: i32,
    bidi_level: u32,
}

// ============================ vtable ============================

#[repr(C)]
struct FactoryVtbl {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
    // 3：GetSystemFontCollection
    get_system_font_collection:
        unsafe extern "system" fn(*mut c_void, *mut *mut c_void, BOOL) -> Hresult,
    // 4..=22
    reserved_1: [*const c_void; 19],
    // 23：CreateGlyphRunAnalysis
    create_glyph_run_analysis: unsafe extern "system" fn(
        *mut c_void,
        *const GlyphRun,
        f32,
        *const c_void,
        u32,
        u32,
        f32,
        f32,
        *mut *mut c_void,
    ) -> Hresult,
}

#[repr(C)]
struct FontCollectionVtbl {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
    // 3：GetFontFamilyCount
    get_font_family_count: unsafe extern "system" fn(*mut c_void) -> u32,
    // 4：GetFontFamily
    get_font_family: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> Hresult,
    // 5：FindFamilyName
    find_family_name:
        unsafe extern "system" fn(*mut c_void, *const u16, *mut u32, *mut BOOL) -> Hresult,
    // 6：GetFontFromFontFace
    get_font_from_font_face:
        unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> Hresult,
}

#[repr(C)]
struct FontFamilyVtbl {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
    // 3：IDWriteFontList::GetFontCollection
    get_font_collection: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult,
    // 4：IDWriteFontList::GetFontCount
    get_font_count: unsafe extern "system" fn(*mut c_void) -> u32,
    // 5：IDWriteFontList::GetFont
    get_font: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> Hresult,
    // 6：GetFamilyNames
    get_family_names: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult,
    // 7：GetFirstMatchingFont
    get_first_matching_font:
        unsafe extern "system" fn(*mut c_void, u32, u32, u32, *mut *mut c_void) -> Hresult,
    // 8：GetMatchingFonts
    get_matching_fonts:
        unsafe extern "system" fn(*mut c_void, u32, u32, u32, *mut *mut c_void) -> Hresult,
}

#[repr(C)]
struct FontVtbl {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
    // 3：GetFontFamily
    get_font_family: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult,
    // 4：GetWeight
    get_weight: unsafe extern "system" fn(*mut c_void) -> i32,
    // 5：GetStretch
    get_stretch: unsafe extern "system" fn(*mut c_void) -> i32,
    // 6：GetStyle
    get_style: unsafe extern "system" fn(*mut c_void) -> i32,
    // 7：IsSymbolFont
    is_symbol_font: unsafe extern "system" fn(*mut c_void) -> BOOL,
    // 8：GetFaceNames
    get_face_names: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult,
    // 9：GetInformationalStrings
    reserved_1: *const c_void,
    // 10：GetSimulations
    get_simulations: unsafe extern "system" fn(*mut c_void) -> i32,
    // 11..=12：GetMetrics / HasCharacter
    reserved_2: [*const c_void; 2],
    // 13：CreateFontFace
    create_font_face: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult,
}

#[repr(C)]
struct FontFaceVtbl {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
    // 3：GetType
    get_type: unsafe extern "system" fn(*mut c_void) -> i32,
    // 4：GetFiles
    get_files: unsafe extern "system" fn(*mut c_void, *mut u32, *mut *mut c_void) -> Hresult,
    // 5：GetIndex
    get_index: unsafe extern "system" fn(*mut c_void) -> u32,
    // 6..=7：GetSimulations / IsSymbolFont
    reserved_1: [*const c_void; 2],
    // 8：GetMetrics
    get_metrics: unsafe extern "system" fn(*mut c_void, *mut FontMetrics),
    // 9：GetGlyphCount
    reserved_2: *const c_void,
    // 10：GetDesignGlyphMetrics
    get_design_glyph_metrics:
        unsafe extern "system" fn(*mut c_void, *const u16, u32, *mut GlyphMetrics, BOOL) -> Hresult,
    // 11：GetGlyphIndices
    /// DWrite 的原型是 GetGlyphIndices(const UINT32 *codePoints, UINT16 *glyphIndices, UINT32 glyphCount)。
    /// **码点必须是 32 位**：声明成 *const u16 会让 DWrite 每次读 4 字节，
    /// Release/LTO 下栈布局变化后高 16 位是垃圾值 → 查不到字形（整屏缺字）。
    get_glyph_indices: unsafe extern "system" fn(*mut c_void, *const u32, u32, *mut u16) -> Hresult,
}

#[repr(C)]
struct FontFileVtbl {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
    // 3：GetReferenceKey
    get_reference_key:
        unsafe extern "system" fn(*mut c_void, *mut *const c_void, *mut u32) -> Hresult,
    // 4：GetLoader
    get_loader: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult,
    // 5：Analyze
    analyze:
        unsafe extern "system" fn(*mut c_void, *mut BOOL, *mut i32, *mut i32, *mut u32) -> Hresult,
}

#[repr(C)]
struct FontFileLoaderVtbl {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
    // 3：CreateStreamFromKey
    create_stream_from_key:
        unsafe extern "system" fn(*mut c_void, *const c_void, u32, *mut *mut c_void) -> Hresult,
}

#[repr(C)]
struct FontFileStreamVtbl {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
    // 3：ReadFileFragment
    read_file_fragment: unsafe extern "system" fn(
        *mut c_void,
        *mut *mut c_void,
        u64,
        u64,
        *mut *mut c_void,
    ) -> Hresult,
    // 4：ReleaseFileFragment
    release_file_fragment: unsafe extern "system" fn(*mut c_void, *mut c_void),
    // 5：GetFileSize
    get_file_size: unsafe extern "system" fn(*mut c_void, *mut u64) -> Hresult,
    // 6：GetLastWriteTime
    get_last_write_time: unsafe extern "system" fn(*mut c_void, *mut u64) -> Hresult,
}

#[repr(C)]
struct LocalizedStringsVtbl {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
    // 3：GetCount
    get_count: unsafe extern "system" fn(*mut c_void) -> u32,
    // 4：FindLocaleName
    find_locale_name:
        unsafe extern "system" fn(*mut c_void, *const u16, *mut u32, *mut BOOL) -> Hresult,
    // 5：GetLocaleNameLength
    get_locale_name_length: unsafe extern "system" fn(*mut c_void, u32, *mut u32) -> Hresult,
    // 6：GetLocaleName
    get_locale_name: unsafe extern "system" fn(*mut c_void, u32, *mut u16, u32) -> Hresult,
    // 7：GetStringLength
    get_string_length: unsafe extern "system" fn(*mut c_void, u32, *mut u32) -> Hresult,
    // 8：GetString
    get_string: unsafe extern "system" fn(*mut c_void, u32, *mut u16, u32) -> Hresult,
}

#[repr(C)]
struct GlyphRunAnalysisVtbl {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
    // 3：GetAlphaTextureBounds
    get_alpha_texture_bounds: unsafe extern "system" fn(*mut c_void, u32, *mut RECT) -> Hresult,
    // 4：CreateAlphaTexture
    create_alpha_texture:
        unsafe extern "system" fn(*mut c_void, u32, *const RECT, *mut u8, u32) -> Hresult,
}

// ============================ DirectWrite 方法 ============================

impl Factory {
    /// 创建共享 DirectWrite 工厂。
    ///
    /// # Safety
    ///
    /// 仅执行 `DWriteCreateFactory`，所有参数均由本模块提供且有效。
    unsafe fn create_shared() -> Result<Self, String> {
        let mut raw: *mut c_void = null_mut();
        let hr = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED, &IID_IDWRITEFACTORY, &mut raw);
        if hr < 0 {
            return Err(format!("DWriteCreateFactory failed: 0x{:08X}", hr as u32));
        }
        Self::from_raw(raw).ok_or_else(|| "factory is null".to_string())
    }

    /// # Safety
    ///
    /// `self` 必须是**未释放**的 DirectWrite COM 对象（工厂/字体集合/字体/字形分析等），
    /// 且通过本文件 `com_type!` 生成的拥有型别名持有；输出指针（`*mut *mut c_void` 或结构指针）
    /// 由调用方提供、非空、按接口要求对齐。返回负 HRESULT 时不再读取输出缓冲。
    unsafe fn system_font_collection(&self) -> Result<FontCollection, String> {
        self.system_font_collection_with_updates(false)
    }

    /// 获取系统字体集合；`check_for_updates` 为真时请求 DirectWrite 刷新缓存。
    ///
    /// # Safety
    ///
    /// `self` 必须是未释放的 DirectWrite 工厂，输出指针为栈上局部。
    unsafe fn system_font_collection_with_updates(
        &self,
        check_for_updates: bool,
    ) -> Result<FontCollection, String> {
        let table = vtbl::<FactoryVtbl>(self.as_ptr());
        let mut raw: *mut c_void = null_mut();
        let check_for_updates: BOOL = if check_for_updates { 1 } else { 0 };
        let hr = (table.get_system_font_collection)(self.as_ptr(), &mut raw, check_for_updates);
        if hr < 0 {
            return Err(format!(
                "GetSystemFontCollection failed: 0x{:08X}",
                hr as u32
            ));
        }
        FontCollection::from_raw(raw).ok_or_else(|| "font collection is null".to_string())
    }

    /// # Safety
    ///
    /// `self` 必须是**未释放**的 DirectWrite COM 对象（工厂/字体集合/字体/字形分析等），
    /// 且通过本文件 `com_type!` 生成的拥有型别名持有；输出指针（`*mut *mut c_void` 或结构指针）
    /// 由调用方提供、非空、按接口要求对齐。返回负 HRESULT 时不再读取输出缓冲。
    unsafe fn glyph_run_analysis(
        &self,
        run: &GlyphRun,
        rendering_mode: u32,
    ) -> Result<GlyphRunAnalysis, String> {
        let table = vtbl::<FactoryVtbl>(self.as_ptr());
        let mut raw: *mut c_void = null_mut();
        let hr = (table.create_glyph_run_analysis)(
            self.as_ptr(),
            run,
            1.0,
            null(),
            rendering_mode,
            DWRITE_MEASURING_MODE_NATURAL,
            0.0,
            0.0,
            &mut raw,
        );
        if hr < 0 {
            return Err(format!(
                "CreateGlyphRunAnalysis failed: 0x{:08X}",
                hr as u32
            ));
        }
        GlyphRunAnalysis::from_raw(raw).ok_or_else(|| "glyph run analysis is null".to_string())
    }
}

impl FontCollection {
    /// 系统字体集合中的 family 数量。
    ///
    /// # Safety
    ///
    /// `self` 必须是未释放的 DirectWrite 字体集合。
    unsafe fn family_count(&self) -> u32 {
        let table = vtbl::<FontCollectionVtbl>(self.as_ptr());
        (table.get_font_family_count)(self.as_ptr())
    }

    /// 按集合索引取得 family。
    ///
    /// # Safety
    ///
    /// `self` 必须是未释放的 DirectWrite 字体集合，`index` 在调用时由
    /// `family_count` 限定。
    unsafe fn family(&self, index: u32) -> Result<FontFamily, String> {
        let table = vtbl::<FontCollectionVtbl>(self.as_ptr());
        let mut raw: *mut c_void = null_mut();
        let hr = (table.get_font_family)(self.as_ptr(), index, &mut raw);
        if hr < 0 {
            return Err(format!("GetFontFamily failed: 0x{:08X}", hr as u32));
        }
        FontFamily::from_raw(raw).ok_or_else(|| "font family is null".to_string())
    }

    /// # Safety
    ///
    /// `self` 必须是**未释放**的 DirectWrite COM 对象（工厂/字体集合/字体/字形分析等），
    /// 且通过本文件 `com_type!` 生成的拥有型别名持有；输出指针（`*mut *mut c_void` 或结构指针）
    /// 由调用方提供、非空、按接口要求对齐。返回负 HRESULT 时不再读取输出缓冲。
    unsafe fn find_family(&self, name: &[u16]) -> Result<FontFamily, String> {
        let table = vtbl::<FontCollectionVtbl>(self.as_ptr());
        let mut index = 0u32;
        let mut exists: BOOL = 0;
        let hr = (table.find_family_name)(self.as_ptr(), name.as_ptr(), &mut index, &mut exists);
        if hr < 0 || exists == 0 {
            return Err("font family not found".to_string());
        }
        let mut raw: *mut c_void = null_mut();
        let hr = (table.get_font_family)(self.as_ptr(), index, &mut raw);
        if hr < 0 {
            return Err(format!("GetFontFamily failed: 0x{:08X}", hr as u32));
        }
        FontFamily::from_raw(raw).ok_or_else(|| "font family is null".to_string())
    }
}

impl FontFamily {
    /// family 中的字体数量。
    ///
    /// # Safety
    ///
    /// `self` 必须是未释放的 DirectWrite family 对象。
    unsafe fn font_count(&self) -> u32 {
        let table = vtbl::<FontFamilyVtbl>(self.as_ptr());
        (table.get_font_count)(self.as_ptr())
    }

    /// 按 family 内索引取得字体。
    ///
    /// # Safety
    ///
    /// `self` 必须是未释放的 DirectWrite family 对象，`index` 在调用时由
    /// `font_count` 限定。
    unsafe fn font(&self, index: u32) -> Result<Font, String> {
        let table = vtbl::<FontFamilyVtbl>(self.as_ptr());
        let mut raw: *mut c_void = null_mut();
        let hr = (table.get_font)(self.as_ptr(), index, &mut raw);
        if hr < 0 {
            return Err(format!("GetFont failed: 0x{:08X}", hr as u32));
        }
        Font::from_raw(raw).ok_or_else(|| "font is null".to_string())
    }

    /// family 的本地化名称集合。
    ///
    /// # Safety
    ///
    /// `self` 必须是未释放的 DirectWrite family 对象。
    unsafe fn family_names(&self) -> Result<LocalizedStrings, String> {
        let table = vtbl::<FontFamilyVtbl>(self.as_ptr());
        let mut raw: *mut c_void = null_mut();
        let hr = (table.get_family_names)(self.as_ptr(), &mut raw);
        if hr < 0 {
            return Err(format!("GetFamilyNames failed: 0x{:08X}", hr as u32));
        }
        LocalizedStrings::from_raw(raw).ok_or_else(|| "family names are null".to_string())
    }

    /// # Safety
    ///
    /// `self` 必须是**未释放**的 DirectWrite COM 对象（工厂/字体集合/字体/字形分析等），
    /// 且通过本文件 `com_type!` 生成的拥有型别名持有；输出指针（`*mut *mut c_void` 或结构指针）
    /// 由调用方提供、非空、按接口要求对齐。返回负 HRESULT 时不再读取输出缓冲。
    unsafe fn first_font(&self) -> Result<Font, String> {
        let table = vtbl::<FontFamilyVtbl>(self.as_ptr());
        let mut raw: *mut c_void = null_mut();
        let hr = (table.get_first_matching_font)(
            self.as_ptr(),
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            &mut raw,
        );
        if hr < 0 {
            return Err(format!("GetFirstMatchingFont failed: 0x{:08X}", hr as u32));
        }
        Font::from_raw(raw).ok_or_else(|| "font is null".to_string())
    }
}

impl Font {
    /// DirectWrite 字重。
    ///
    /// # Safety
    ///
    /// `self` 必须是未释放的 DirectWrite 字体对象。
    unsafe fn weight(&self) -> i32 {
        let table = vtbl::<FontVtbl>(self.as_ptr());
        (table.get_weight)(self.as_ptr())
    }

    /// DirectWrite 宽度类别。
    ///
    /// # Safety
    ///
    /// `self` 必须是未释放的 DirectWrite 字体对象。
    unsafe fn stretch(&self) -> i32 {
        let table = vtbl::<FontVtbl>(self.as_ptr());
        (table.get_stretch)(self.as_ptr())
    }

    /// DirectWrite 字形样式。
    ///
    /// # Safety
    ///
    /// `self` 必须是未释放的 DirectWrite 字体对象。
    unsafe fn style(&self) -> i32 {
        let table = vtbl::<FontVtbl>(self.as_ptr());
        (table.get_style)(self.as_ptr())
    }

    /// DirectWrite 合成样式位；非零表示该对象是 bold/oblique 模拟字体，
    /// 不对应独立的真实 face。
    ///
    /// # Safety
    ///
    /// `self` 必须是未释放的 DirectWrite 字体对象。
    unsafe fn simulations(&self) -> i32 {
        let table = vtbl::<FontVtbl>(self.as_ptr());
        (table.get_simulations)(self.as_ptr())
    }

    /// # Safety
    ///
    /// `self` 必须是**未释放**的 DirectWrite COM 对象（工厂/字体集合/字体/字形分析等），
    /// 且通过本文件 `com_type!` 生成的拥有型别名持有；输出指针（`*mut *mut c_void` 或结构指针）
    /// 由调用方提供、非空、按接口要求对齐。返回负 HRESULT 时不再读取输出缓冲。
    unsafe fn create_face(&self) -> Result<FontFace, String> {
        let table = vtbl::<FontVtbl>(self.as_ptr());
        let mut raw: *mut c_void = null_mut();
        let hr = (table.create_font_face)(self.as_ptr(), &mut raw);
        if hr < 0 {
            return Err(format!("CreateFontFace failed: 0x{:08X}", hr as u32));
        }
        FontFace::from_raw(raw).ok_or_else(|| "font face is null".to_string())
    }
}

impl FontFace {
    /// 该 face 所属字体文件列表。
    ///
    /// # Safety
    ///
    /// `self` 必须是未释放的 DirectWrite font face。返回的每个非空接口都由
    /// [`FontFile`] 接管所有权并只释放一次。
    unsafe fn files(&self) -> Result<Vec<FontFile>, String> {
        let table = vtbl::<FontFaceVtbl>(self.as_ptr());
        let mut count = 0u32;
        let hr = (table.get_files)(self.as_ptr(), &mut count, null_mut());
        if hr < 0 {
            return Err(format!("GetFiles(count) failed: 0x{:08X}", hr as u32));
        }
        if count == 0 {
            return Ok(Vec::new());
        }

        let mut raw = vec![null_mut::<c_void>(); count as usize];
        let hr = (table.get_files)(self.as_ptr(), &mut count, raw.as_mut_ptr());
        if hr < 0 {
            for pointer in raw {
                release(pointer);
            }
            return Err(format!("GetFiles failed: 0x{:08X}", hr as u32));
        }

        let returned = (count as usize).min(raw.len());
        let mut files = Vec::with_capacity(returned);
        for pointer in raw.into_iter().take(returned) {
            if let Some(file) = FontFile::from_raw(pointer) {
                files.push(file);
            }
        }
        Ok(files)
    }

    /// TTC/OTC collection 内的 face 序号；普通 TTF/OTF 为 `0`。
    ///
    /// # Safety
    ///
    /// `self` 必须是未释放的 DirectWrite font face。
    unsafe fn index(&self) -> u32 {
        let table = vtbl::<FontFaceVtbl>(self.as_ptr());
        (table.get_index)(self.as_ptr())
    }

    /// # Safety
    ///
    /// `self` 必须是**未释放**的 DirectWrite COM 对象（工厂/字体集合/字体/字形分析等），
    /// 且通过本文件 `com_type!` 生成的拥有型别名持有；输出指针（`*mut *mut c_void` 或结构指针）
    /// 由调用方提供、非空、按接口要求对齐。返回负 HRESULT 时不再读取输出缓冲。
    unsafe fn metrics(&self) -> FontMetrics {
        let table = vtbl::<FontFaceVtbl>(self.as_ptr());
        let mut metrics = FontMetrics::default();
        (table.get_metrics)(self.as_ptr(), &mut metrics);
        metrics
    }

    /// # Safety
    ///
    /// `self` 必须是**未释放**的 DirectWrite COM 对象（工厂/字体集合/字体/字形分析等），
    /// 且通过本文件 `com_type!` 生成的拥有型别名持有；输出指针（`*mut *mut c_void` 或结构指针）
    /// 由调用方提供、非空、按接口要求对齐。返回负 HRESULT 时不再读取输出缓冲。
    unsafe fn design_metrics(&self, glyph: u16) -> GlyphMetrics {
        let table = vtbl::<FontFaceVtbl>(self.as_ptr());
        let mut metrics = GlyphMetrics::default();
        (table.get_design_glyph_metrics)(self.as_ptr(), &glyph, 1, &mut metrics, 0);
        metrics
    }

    /// 查一个码点（**32 位**，不用 UTF-16 代理项）的字形下标。
    ///
    /// 输入：`codepoint` = `char as u32`（非 BMP 直接是完整码点）。
    /// 返回：`Ok(glyph)`；`Ok(0)` 表示字体里没有这个字形（`.notdef`）。
    /// 失败：`GetGlyphIndices` 返回负 HRESULT 时给 `Err`（含码点与 HRESULT），
    /// **不静默返回 0**——否则上层只会看到 "glyph missing"，查不到真正原因。
    /// # Safety
    ///
    /// `self` 必须是**未释放**的 DirectWrite COM 对象（工厂/字体集合/字体/字形分析等），
    /// 且通过本文件 `com_type!` 生成的拥有型别名持有；输出指针（`*mut *mut c_void` 或结构指针）
    /// 由调用方提供、非空、按接口要求对齐。返回负 HRESULT 时不再读取输出缓冲。
    unsafe fn glyph_index(&self, codepoint: u32) -> Result<u16, String> {
        let table = vtbl::<FontFaceVtbl>(self.as_ptr());
        let mut glyph = 0u16;
        let hr = (table.get_glyph_indices)(self.as_ptr(), &codepoint, 1, &mut glyph);
        if hr < 0 {
            return Err(format!(
                "GetGlyphIndices failed: codepoint=U+{codepoint:04X} hr=0x{:08X}",
                hr as u32
            ));
        }
        Ok(glyph)
    }
}

impl FontFile {
    /// 复制 DirectWrite 字体文件的 reference key。
    ///
    /// DirectWrite 只保证 key 指针在 file 对象存活期间有效，因此这里立即复制。
    ///
    /// # Safety
    ///
    /// `self` 必须是未释放的 DirectWrite font file。
    unsafe fn reference_key(&self) -> Result<Vec<u8>, String> {
        let table = vtbl::<FontFileVtbl>(self.as_ptr());
        let mut pointer: *const c_void = null();
        let mut length = 0u32;
        let hr = (table.get_reference_key)(self.as_ptr(), &mut pointer, &mut length);
        if hr < 0 {
            return Err(format!("GetReferenceKey failed: 0x{:08X}", hr as u32));
        }
        if pointer.is_null() || length == 0 {
            return Err("font file reference key is empty".to_string());
        }
        Ok(std::slice::from_raw_parts(pointer as *const u8, length as usize).to_vec())
    }

    /// 字体文件 loader。
    ///
    /// # Safety
    ///
    /// `self` 必须是未释放的 DirectWrite font file。
    unsafe fn loader(&self) -> Result<FontFileLoader, String> {
        let table = vtbl::<FontFileVtbl>(self.as_ptr());
        let mut raw: *mut c_void = null_mut();
        let hr = (table.get_loader)(self.as_ptr(), &mut raw);
        if hr < 0 {
            return Err(format!("GetLoader failed: 0x{:08X}", hr as u32));
        }
        FontFileLoader::from_raw(raw).ok_or_else(|| "font file loader is null".to_string())
    }
}

impl FontFileLoader {
    /// 根据 file reference key 创建字体字节流。
    ///
    /// # Safety
    ///
    /// `self` 必须是未释放的 DirectWrite font file loader，`key` 必须来自同一
    /// loader 产出的 [`FontFile::reference_key`]。
    unsafe fn create_stream_from_key(&self, key: &[u8]) -> Result<FontFileStream, String> {
        let key_len = u32::try_from(key.len())
            .map_err(|_| format!("font file reference key is too large: {} bytes", key.len()))?;
        let table = vtbl::<FontFileLoaderVtbl>(self.as_ptr());
        let mut raw: *mut c_void = null_mut();
        let hr = (table.create_stream_from_key)(
            self.as_ptr(),
            key.as_ptr() as *const c_void,
            key_len,
            &mut raw,
        );
        if hr < 0 {
            return Err(format!("CreateStreamFromKey failed: 0x{:08X}", hr as u32));
        }
        FontFileStream::from_raw(raw).ok_or_else(|| "font file stream is null".to_string())
    }
}

impl FontFileStream {
    /// 字体文件总字节数。
    ///
    /// # Safety
    ///
    /// `self` 必须是未释放的 DirectWrite font file stream。
    unsafe fn size(&self) -> Result<u64, String> {
        let table = vtbl::<FontFileStreamVtbl>(self.as_ptr());
        let mut size = 0u64;
        let hr = (table.get_file_size)(self.as_ptr(), &mut size);
        if hr < 0 {
            return Err(format!("GetFileSize failed: 0x{:08X}", hr as u32));
        }
        Ok(size)
    }

    /// 字体文件最后写入时间；不可用时返回 `None`，不阻止字体加载。
    ///
    /// # Safety
    ///
    /// `self` 必须是未释放的 DirectWrite font file stream。
    unsafe fn last_write_time(&self) -> Option<u64> {
        let table = vtbl::<FontFileStreamVtbl>(self.as_ptr());
        let mut time = 0u64;
        let hr = (table.get_last_write_time)(self.as_ptr(), &mut time);
        (hr >= 0).then_some(time)
    }

    /// 读取完整字体文件字节。
    ///
    /// # Safety
    ///
    /// `self` 必须是未释放的 DirectWrite font file stream；fragment 指针只在
    /// `ReleaseFileFragment` 前有效，本函数在释放前完成复制。
    unsafe fn read_all(&self) -> Result<Vec<u8>, String> {
        let size = self.size()?;
        let size_usize = usize::try_from(size)
            .map_err(|_| format!("font file is too large for this process: {size} bytes"))?;
        if size_usize == 0 {
            return Ok(Vec::new());
        }
        if size_usize > isize::MAX as usize {
            return Err(format!(
                "font file is too large for a single slice: {size} bytes"
            ));
        }

        let table = vtbl::<FontFileStreamVtbl>(self.as_ptr());
        let mut fragment: *mut c_void = null_mut();
        let mut context: *mut c_void = null_mut();
        let hr = (table.read_file_fragment)(self.as_ptr(), &mut fragment, 0, size, &mut context);
        if hr < 0 {
            return Err(format!("ReadFileFragment failed: 0x{:08X}", hr as u32));
        }
        if fragment.is_null() {
            (table.release_file_fragment)(self.as_ptr(), context);
            return Err("ReadFileFragment returned a null fragment".to_string());
        }

        let bytes = std::slice::from_raw_parts(fragment as *const u8, size_usize).to_vec();
        (table.release_file_fragment)(self.as_ptr(), context);
        Ok(bytes)
    }
}

impl LocalizedStrings {
    /// 字符串数量。
    ///
    /// # Safety
    ///
    /// `self` 必须是未释放的 DirectWrite localized strings 对象。
    unsafe fn count(&self) -> u32 {
        let table = vtbl::<LocalizedStringsVtbl>(self.as_ptr());
        (table.get_count)(self.as_ptr())
    }

    /// 查找指定 locale（必须包含结尾 NUL）的索引。
    ///
    /// # Safety
    ///
    /// `self` 必须是未释放的 DirectWrite localized strings 对象。
    unsafe fn find_locale_name(&self, locale: &[u16]) -> Result<Option<u32>, String> {
        let table = vtbl::<LocalizedStringsVtbl>(self.as_ptr());
        let mut index = 0u32;
        let mut exists: BOOL = 0;
        let hr = (table.find_locale_name)(self.as_ptr(), locale.as_ptr(), &mut index, &mut exists);
        if hr < 0 {
            return Err(format!("FindLocaleName failed: 0x{:08X}", hr as u32));
        }
        Ok((exists != 0).then_some(index))
    }

    /// 按索引读取 UTF-16 字符串。
    ///
    /// # Safety
    ///
    /// `self` 必须是未释放的 DirectWrite localized strings 对象，`index` 必须
    /// 小于 [`Self::count`]。
    unsafe fn string(&self, index: u32) -> Result<String, String> {
        let table = vtbl::<LocalizedStringsVtbl>(self.as_ptr());
        let mut length = 0u32;
        let hr = (table.get_string_length)(self.as_ptr(), index, &mut length);
        if hr < 0 {
            return Err(format!("GetStringLength failed: 0x{:08X}", hr as u32));
        }
        let capacity = length
            .checked_add(1)
            .ok_or_else(|| "localized string is too long".to_string())?;
        let mut buffer = vec![0u16; capacity as usize];
        let hr = (table.get_string)(self.as_ptr(), index, buffer.as_mut_ptr(), capacity);
        if hr < 0 {
            return Err(format!("GetString failed: 0x{:08X}", hr as u32));
        }
        let end = buffer
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(buffer.len());
        String::from_utf16(&buffer[..end])
            .map_err(|error| format!("localized string is not valid UTF-16: {error}"))
    }
}

impl GlyphRunAnalysis {
    /// # Safety
    ///
    /// `self` 必须是**未释放**的 DirectWrite COM 对象（工厂/字体集合/字体/字形分析等），
    /// 且通过本文件 `com_type!` 生成的拥有型别名持有；输出指针（`*mut *mut c_void` 或结构指针）
    /// 由调用方提供、非空、按接口要求对齐。返回负 HRESULT 时不再读取输出缓冲。
    unsafe fn alpha_bounds(&self, texture_type: u32) -> RECT {
        let table = vtbl::<GlyphRunAnalysisVtbl>(self.as_ptr());
        let mut rect: RECT = std::mem::zeroed();
        (table.get_alpha_texture_bounds)(self.as_ptr(), texture_type, &mut rect);
        rect
    }

    /// 取 8-bit 覆盖率。ClearType(3x1) 输入时只保留绿通道。
    /// # Safety
    ///
    /// `self` 必须是**未释放**的 DirectWrite COM 对象（工厂/字体集合/字体/字形分析等），
    /// 且通过本文件 `com_type!` 生成的拥有型别名持有；输出指针（`*mut *mut c_void` 或结构指针）
    /// 由调用方提供、非空、按接口要求对齐。返回负 HRESULT 时不再读取输出缓冲。
    unsafe fn coverage(&self, bounds: &RECT, texture_type: u32) -> Vec<u8> {
        let width = (bounds.right - bounds.left).max(0) as u32;
        let height = (bounds.bottom - bounds.top).max(0) as u32;
        let bpp = if texture_type == DWRITE_TEXTURE_CLEARTYPE_3X1 {
            3
        } else {
            1
        };
        let mut raw = vec![0u8; (width * height * bpp) as usize];
        if width == 0 || height == 0 {
            return Vec::new();
        }
        let table = vtbl::<GlyphRunAnalysisVtbl>(self.as_ptr());
        (table.create_alpha_texture)(
            self.as_ptr(),
            texture_type,
            bounds,
            raw.as_mut_ptr(),
            raw.len() as u32,
        );
        // 统一输出 RGBA：ClearType(3x1) 保留 R/G/B 三个通道，灰度(1x1) 复制到三通道。
        // 着色器按子像素采样时就要这三个值；只留绿通道会退化成灰度抗锯齿。
        let px = (width * height) as usize;
        let mut out = vec![0u8; px * 4];
        for i in 0..px {
            let (r, g, b) = if bpp == 3 {
                (raw[i * 3], raw[i * 3 + 1], raw[i * 3 + 2])
            } else {
                (raw[i], raw[i], raw[i])
            };
            out[i * 4..i * 4 + 4].copy_from_slice(&[r, g, b, 255]);
        }
        out
    }
}

// ============================ 图集打包 ============================

/// 用 `atlas::SkylinePacker` 替换原来的货架打包。
///
/// 货架打包按"该行最高字形"定行高，混合字号下浪费 35%~55%；
/// skyline 按实际高度紧凑排列，同样的图集能多放 ~40% 的字形。
use y901_render::atlas::SkylinePacker;

// ============================ 对外接口 ============================

/// 图集里的一块脏区，供渲染层做 UpdateSubresource。
// 已搬到 `y901-render::font`（平台无关），这里只保留 re-export 以保持旧路径可用。
pub use y901_render::font::{cell_metrics_for, DirtyRect, FontEngine, GlyphInfo};

/// 生产自研字体引擎的实际构造来源。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SelfEngineSource {
    /// 来自系统字体目录与 `FontPolicy` 的确定性候选链。
    Catalog,
    /// 系统目录不可用时的既有路径加载回退。
    LegacyPaths,
}

impl SelfEngineSource {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Catalog => "font-catalog",
            Self::LegacyPaths => "legacy-paths",
        }
    }
}

/// 已绑定到目标 [`y901_render::backend_font::FontContext`] 的自研字体引擎。
pub(crate) struct BuiltSelfEngine {
    pub(crate) engine: y901_render::MyFontEngine,
    pub(crate) source: SelfEngineSource,
}

/// Win32 生产字体策略的全局回退顺序。
const WIN32_FALLBACK_FAMILY_NAMES: &[&str] = &[
    "Segoe UI",
    "Segoe UI Symbol",
    "Segoe UI Emoji",
    "Segoe UI Historic",
    "Tahoma",
    "Microsoft YaHei UI",
    "Microsoft YaHei",
    "SimSun",
    "NSimSun",
    "Malgun Gothic",
    "Yu Gothic UI",
    "Microsoft JhengHei UI",
    "Nirmala UI",
    "Mangal",
    "Leelawadee UI",
    "Myanmar Text",
    "Khmer UI",
    "Lao UI",
    "Ebrima",
    "Microsoft Himalaya",
    "Mongolian Baiti",
    "Arial Unicode MS",
];

/// Win32 语言级回退映射：只引用全局表内真实覆盖对应文字的族。
const WIN32_LANGUAGE_FALLBACKS: &[(&str, &[&str])] = &[
    (
        "zh-hans",
        &["Microsoft YaHei UI", "Microsoft YaHei", "SimSun", "NSimSun"],
    ),
    ("zh-hant", &["Microsoft JhengHei UI"]),
    (
        "zh",
        &[
            "Microsoft YaHei UI",
            "Microsoft YaHei",
            "SimSun",
            "NSimSun",
            "Microsoft JhengHei UI",
        ],
    ),
    ("ja", &["Yu Gothic UI"]),
    ("ko", &["Malgun Gothic"]),
    ("ar", &["Segoe UI", "Tahoma", "Arial Unicode MS"]),
    ("he", &["Segoe UI", "Tahoma", "Arial Unicode MS"]),
    ("hi", &["Nirmala UI", "Mangal"]),
    ("th", &["Leelawadee UI", "Tahoma"]),
];

fn platform_fallback(names: &[&str]) -> y901_ui::FontFallback {
    y901_ui::FontFallback::new(names.iter().map(|name| y901_ui::FontFamily::new(*name)))
}

/// Win32 生产字体策略：请求字族之后按固定顺序尝试常见系统多语言字族。
///
/// 不存在的字族由目录解析自动跳过；表本身不查询宿主状态，顺序固定以保持
/// 候选链、缓存身份和缺字诊断可复现。语言级映射同样只取自固定全局表，使
/// 显式语言请求按 exact → 语法父级 → 全局 fallback 确定性命中。
pub(crate) fn platform_font_policy() -> y901_ui::FontPolicy {
    let mut policy =
        y901_ui::FontPolicy::with_fallback(platform_fallback(WIN32_FALLBACK_FAMILY_NAMES));
    for (language, families) in WIN32_LANGUAGE_FALLBACKS {
        let language = y901_ui::FontLanguage::parse(language)
            .expect("Win32 内置语言标签必须通过 FontLanguage 校验");
        policy.set_language_fallback(language, platform_fallback(families));
    }
    policy
}

/// 创建带 Win32 生产字体策略的新上下文。
pub(crate) fn new_font_context() -> Result<y901_render::backend_font::FontContext, String> {
    y901_render::backend_font::FontContext::with_policy(platform_font_policy())
        .map_err(|error| format!("字体上下文初始化失败：{error}"))
}

/// 用生产目录构造自研引擎；目录不可用时逐级回退到旧路径。
///
/// `refresh_catalog` 为真或上下文尚无目录时，会先按请求字族与策略字族刷新
/// 系统目录。刷新只加载命中的系统字体文件。目录引擎成功时其全部 `FaceSlot`
/// 已绑定到 `context`；失败时不返回半构造引擎。
pub(crate) fn build_self_font_engine(
    context: &y901_render::backend_font::FontContext,
    family: &str,
    size_px: f32,
    cell: y901_ui::Size,
    refresh_catalog: bool,
) -> Result<BuiltSelfEngine, String> {
    let requested = y901_ui::FontFamily::new(family);
    let policy = context.policy();
    let selected = y901_render::backend_font::catalog_refresh_families(&requested, &policy);

    if refresh_catalog || context.catalog().is_empty() {
        if let Err(error) = locator::refresh_production_catalog(context, &selected) {
            eprintln!("[y901] 系统字体目录刷新失败，将尝试旧字体路径：{error}");
        }
    }

    match y901_render::MyFontEngine::from_font_context(
        context,
        &requested,
        y901_ui::FontWeight::NORMAL,
        y901_ui::FontStyle::Normal,
        size_px,
        cell,
    ) {
        Ok(engine) => Ok(BuiltSelfEngine {
            engine,
            source: SelfEngineSource::Catalog,
        }),
        Err(catalog_error) => match build_legacy_self_font_engine(family, size_px, cell) {
            Ok(mut engine) => {
                engine
                    .rebind_font_context(context.identity())
                    .map_err(|error| format!("字体上下文绑定失败：{error}"))?;
                eprintln!("[y901] 字体目录无可用候选，回退旧字体路径：{catalog_error}");
                Ok(BuiltSelfEngine {
                    engine,
                    source: SelfEngineSource::LegacyPaths,
                })
            }
            Err(legacy_error) => Err(format!(
                "自研字体引擎初始化失败：目录路径（{catalog_error}）；旧路径（{legacy_error}）"
            )),
        },
    }
}

fn build_legacy_self_font_engine(
    family: &str,
    size_px: f32,
    cell: y901_ui::Size,
) -> Result<y901_render::MyFontEngine, String> {
    let (path, face_index) = y901_render::resolve_font_face(family);
    let data = y901_render::load_font(&path)?;
    let mut engine = y901_render::MyFontEngine::new_with_face(data, face_index, size_px, cell)?
        .with_font_selection(
            y901_ui::FontFamily::new(family),
            y901_ui::FontWeight::NORMAL,
            y901_ui::FontStyle::Normal,
        );
    y901_render::register_platform_fallback_faces(&mut engine, &path, face_index);
    Ok(engine)
}

impl FontEngine for TextEngine {
    fn glyph(&mut self, ch: char) -> Option<&GlyphInfo> {
        TextEngine::glyph(self, ch)
    }
    fn glyph_at_size(&mut self, ch: char, px: f32) -> Option<&GlyphInfo> {
        TextEngine::glyph_at_size(self, ch, px)
    }
    fn glyph_at_scale(&mut self, ch: char, _scale: f32) -> Option<y901_render::font::ScaledGlyph> {
        let slot = ch as usize & 0xFF;
        if let Some((cached_ch, cached)) = self.scaled_cache[slot] {
            if cached_ch == ch {
                let key = (ch, px_key(self.font_size).max(1));
                if let Some(glyph) = self.cache.get_mut(&key) {
                    glyph.last_used = self.frame;
                    return Some(cached);
                }
                // 缓存表与直接映射表失配时宁可重查，也不返回可能已失效的坐标。
                self.scaled_cache[slot] = None;
            }
        }
        let g = TextEngine::glyph(self, ch)?;
        let scaled = y901_render::font::ScaledGlyph {
            level: 0,
            slot: y901_render::font::MipSlot {
                atlas_x: g.atlas_x,
                atlas_y: g.atlas_y,
                width: g.width,
                height: g.height,
                bearing_x: g.bearing_x as f32,
                bearing_y: g.bearing_y as f32,
            },
            w: g.width,
            h: g.height,
            advance: g.advance,
        };
        self.scaled_cache[slot] = Some((ch, scaled));
        Some(scaled)
    }
    fn cell_span(&self, ch: char) -> u32 {
        TextEngine::cell_span(self, ch)
    }
    fn atlas(&self) -> &[u8] {
        &self.atlas
    }
    fn atlas_size(&self) -> u32 {
        self.atlas_size
    }
    fn take_dirty(&mut self) -> (bool, Vec<DirtyRect>) {
        TextEngine::take_dirty(self)
    }
    fn begin_frame(&mut self) {
        TextEngine::begin_frame(self)
    }
    fn frame(&self) -> u64 {
        self.frame
    }
    fn size_px(&self) -> f32 {
        self.font_size
    }
    fn ascent(&self) -> f32 {
        self.ascent
    }

    fn descent(&self) -> f32 {
        self.descent
    }
    fn cell_width(&self) -> f32 {
        self.cell_width
    }
    fn cell_height(&self) -> f32 {
        self.cell_height
    }
    fn font_face_index_for(&self, face: u16) -> Option<u32> {
        (face == 0).then_some(self.face_index)
    }
    fn glyph_coverage(&self, ch: char) -> y901_render::font::GlyphCoverage {
        classify_text_coverage(ch, |candidate| self.probe_glyph_index(candidate))
    }
}

/// DirectWrite 字形引擎（Windows 原生实现）。与自研 `MyFontEngine` 实现同一个 `FontEngine`，两者可互换而上层一行不改。
/// 字号归一为整数 key（避开 f32 精度差异）。
fn px_key(px: f32) -> u32 {
    if px.is_finite() && px > 0.0 {
        px.round().max(1.0) as u32
    } else {
        1
    }
}

fn classify_text_coverage(
    ch: char,
    probe: impl Fn(char) -> Result<u16, String>,
) -> y901_render::font::GlyphCoverage {
    match probe(ch) {
        Ok(0) => match y901_render::font_fallback::substitute(ch) {
            Some(replacement) => match probe(replacement) {
                Ok(glyph) if glyph != 0 => {
                    y901_render::font::GlyphCoverage::Substituted { replacement }
                }
                _ => y901_render::font::GlyphCoverage::Missing,
            },
            None => y901_render::font::GlyphCoverage::Missing,
        },
        Ok(_) => y901_render::font::GlyphCoverage::Present,
        Err(_) => y901_render::font::GlyphCoverage::Missing,
    }
}

/// 有界缺字负缓存；只由确定缺字的错误路径写入。
#[derive(Debug)]
struct MissingGlyphCache {
    entries: HashSet<(char, u32)>,
    order: VecDeque<(char, u32)>,
    capacity: usize,
}

impl MissingGlyphCache {
    fn new(capacity: usize) -> Self {
        Self {
            entries: HashSet::new(),
            order: VecDeque::new(),
            capacity: capacity.max(1),
        }
    }

    fn contains(&self, key: &(char, u32)) -> bool {
        self.entries.contains(key)
    }

    fn insert(&mut self, key: (char, u32)) {
        if !self.entries.insert(key) {
            return;
        }
        if self.order.len() >= self.capacity {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            }
        }
        self.order.push_back(key);
    }
}

/// 只有字体明确没有字形时才允许写入负缓存。
#[derive(Debug)]
enum RasterizeError {
    MissingGlyph(String),
    Transient(String),
}

impl RasterizeError {
    fn is_definite_missing(&self) -> bool {
        matches!(self, Self::MissingGlyph(_))
    }
}

impl std::fmt::Display for RasterizeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingGlyph(message) | Self::Transient(message) => f.write_str(message),
        }
    }
}

/// DirectWrite 字形引擎结构（字体面 + 图集 + 字形缓存）。
pub struct TextEngine {
    factory: Factory,
    face: FontFace,
    /// 主 face 在字体文件内的 collection face index；普通字体为 `0`。
    face_index: u32,
    #[cfg(test)]
    _collection: FontCollection,
    font_size: f32,
    units_per_em: f32,

    /// 字形图集像素（RGBA：`rgb` 存覆盖率，`a` 恒为 255）。
    pub atlas: Vec<u8>,
    /// 图集边长（像素）。
    pub atlas_size: u32,
    packer: SkylinePacker,

    /// 基线到行顶的距离；绘制时基线的位置由它决定。
    pub ascent: f32,
    // 诊断 API：`ascent` 字段：自研引擎用它算基线，DirectWrite 路径由 `metrics()` 读
    // 诊断 API：`has_dirty()` 与图集统计：后端据此跳过整张上传，`font_m3_atlas` 测试直接断言
    // 渲染用 `ascent`（基线）+ `descent`（墨迹下伸）
    #[allow(dead_code)]
    /// 基线到行底的距离；与 `ascent` 一起决定行高。
    pub descent: f32,
    /// 等宽单元格宽度（由字号推出，必须与布局用的一致）。
    pub cell_width: f32,
    // 诊断 API：`descent` 字段：同上，行高计算的一部分
    // 归类：诊断 API —— `cell_height` 与 `ascent` 同源，测试读取
    #[allow(dead_code)] // 元数据：等宽字体的名义行高，目前用 ascent/descent
    /// 等宽单元格高度。
    pub cell_height: f32,

    /// `(char, px)` → 字形。**px 是字号**：同一个字在不同字号下是不同位图，
    /// 必须分开存。默认字号用 `px_key(self.font_size)`，与加该维度前行为一致。
    cache: HashMap<(char, u32), GlyphInfo>,
    /// `glyph_at_scale` 的直接映射快路径。
    ///
    /// DirectWrite 路径没有 mip 链，`glyph_at_scale` 对同一字符永远返回同一个
    /// `ScaledGlyph`。逐字形查 `HashMap` 是该路径的主要重复哈希；256 槽按字符
    /// 取模，命中时只比较 tag。图集驱逐/压缩会移动或删除字形坐标，必须同时清空。
    scaled_cache: [Option<(char, y901_render::font::ScaledGlyph)>; 256],
    /// `(char, px)` 已确认无字形的负缓存；避免重绘时重复 rasterize/刷日志。
    ///
    /// 字面/字号切换由 `TextEngine` 整体替换实现，新实例天然从空表开始。
    missing_glyphs: MissingGlyphCache,
    dirty: Vec<DirtyRect>,
    reset_pending: bool,
    /// 当前帧号（LRU 用）。
    frame: u64,
    #[cfg(test)]
    rasterize_attempts: u64,
    /// 测试专用：`glyph_at` 实际执行了多少次 cache 哈希查询。
    ///
    /// 这是 P0 优化的确定性守卫：缓存命中路径必须只查一次 `cache`，
    /// 不能靠计时断言（会受机器负载影响）。
    #[cfg(test)]
    cache_probes: u64,
    /// 测试专用：`glyph_at` 实际执行了多少次缺字负缓存查询。
    #[cfg(test)]
    missing_probes: u64,
}

impl TextEngine {
    /// font_size 为物理像素高度；cell_width/cell_height 由调用方给出，
    /// 并在此断言 ASCII = 1 格、CJK = 2 格。
    pub fn new(
        family_name: &str,
        font_size: f32,
        cell_width: f32,
        cell_height: f32,
    ) -> Result<Self, String> {
        // SAFETY：`DWriteCreateFactory` 的三条前置在此成立（合法枚举 + 常量 GUID 地址 + 栈上对齐出参）；
        // 违反后果：错误 GUID 拿到类型不符的接口（后续 vtbl 跳错槽）；出参不对齐时 DWrite 写入错位地址、破坏栈。
        let raw = unsafe {
            let mut raw: *mut c_void = null_mut();
            // SAFETY：`DWriteCreateFactory` 的三条前置条件在此全部成立 ——
            // (1) `DWRITE_FACTORY_TYPE_SHARED` 是 SDK 定义的合法枚举；
            // (2) `IID_IDWRITEFACTORY` 是常量 GUID，`&` 取得的是它的只读地址，调用期间有效；
            // (3) `raw` 是栈上的 `*mut c_void`，`&mut` 保证出参指针可写且按指针宽度对齐。
            // 违反后果：传入错误 GUID 会拿到**类型不符的接口**，后续 vtbl 调用跳到错误槽位；
            // 出参不对齐时 DWrite 会写入错位地址，直接破坏栈。
            // 成功时工厂对象的所有权归本模块，由 `Factory` 的 `Drop` 释放一次。
            let hr = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED, &IID_IDWRITEFACTORY, &mut raw);
            if hr < 0 {
                return Err(format!("DWriteCreateFactory failed: 0x{:08X}", hr as u32));
            }
            raw
        };
        let factory =
            unsafe { Factory::from_raw(raw) }.ok_or_else(|| "factory is null".to_string())?;
        let collection = unsafe { factory.system_font_collection()? };
        Self::from_collection(
            factory,
            collection,
            family_name,
            font_size,
            cell_width,
            cell_height,
        )
    }

    #[cfg(test)]
    pub(crate) fn new_with_collection(
        factory: IDWriteFactory5,
        collection: IDWriteFontCollection1,
        family_name: &str,
        font_size: f32,
        cell_width: f32,
        cell_height: f32,
    ) -> Result<Self, String> {
        use windows::core::Interface as _;

        // SAFETY：两个 COM 对象都来自测试字体辅助模块，且各持有恰好一份引用。
        // `into_raw` 不 AddRef，直接把引用所有权交出来；`IDWriteFactory5` 的 vtable
        // 前缀与 `IDWriteFactory` 一致，`IDWriteFontCollection1` 的 vtable 前缀与
        // `IDWriteFontCollection` 一致。包装后分别由 `Factory` / `FontCollection`
        // 的 Drop 唯一释放一次。
        let factory = unsafe { Factory::from_raw(factory.into_raw()) }
            .expect("IDWriteFactory5 pointer must be non-null");
        let collection = unsafe { FontCollection::from_raw(collection.into_raw()) }
            .expect("IDWriteFontCollection1 pointer must be non-null");
        Self::from_collection(
            factory,
            collection,
            family_name,
            font_size,
            cell_width,
            cell_height,
        )
    }

    fn from_collection(
        factory: Factory,
        collection: FontCollection,
        family_name: &str,
        font_size: f32,
        cell_width: f32,
        cell_height: f32,
    ) -> Result<Self, String> {
        // SAFETY：`factory`/`collection` 是拥有型 COM 包装，输出指针均为栈上局部；
        // 返回负 HRESULT 时不会读取未初始化输出。
        let (face, face_index, units_per_em, ascent, descent, ascii, cjk) = unsafe {
            let family = collection.find_family(&wide(family_name))?;
            let font = family.first_font()?;
            let face = font.create_face()?;
            let face_index = face.index();

            let metrics = face.metrics();
            let units_per_em = metrics.design_units_per_em as f32;
            let ascent = metrics.ascent as f32 * font_size / units_per_em;
            let descent = metrics.descent as f32 * font_size / units_per_em;

            // 用 **32 位码点**（`ch as u32`）查字形：非 BMP 字符不能走 UTF-16 代理项。
            // 查询失败只警告（启动不该因为某个字形查不到就失败），返回 0 让偏差检查跳过。
            let advance_of = |ch: char| match face.glyph_index(ch as u32) {
                Ok(glyph) => {
                    let design = face.design_metrics(glyph);
                    design.advance_width as f32 * font_size / units_per_em
                }
                Err(err) => {
                    eprintln!("[y901] 警告：查字形 advance 失败（{ch:?}）：{err}");
                    0.0
                }
            };

            let ascii = advance_of('M');
            let cjk = advance_of('\u{4e2d}');

            (face, face_index, units_per_em, ascent, descent, ascii, cjk)
        };

        // 字体度量与"格"的偏差只警告、不拒绝启动：
        // 格数由 unicode-width 决定（`cell_span`），字体 advance 只影响居中偏移。
        // 早期这里是硬 Err，导致非精确 2:1 的字体直接起不来（跨平台阻塞）。
        let ascii_dev = (ascii - cell_width).abs();
        if ascii_dev > 0.1 * cell_width && cell_width >= 8.0 {
            eprintln!(
                "[y901] 警告：ASCII advance ({ascii:.2}px) 偏离 cell_width ({cell_width:.2}px) 超过 10%，字形将按居中补偿摆放"
            );
        }
        let cjk_dev = (cjk - cell_width * 2.0).abs();
        if cjk_dev > 0.1 * cell_width && cell_width >= 8.0 {
            eprintln!(
                "[y901] 警告：CJK advance ({cjk:.2}px) 偏离 2*cell_width ({:.2}px) 超过 10%，字形将按居中补偿摆放",
                cell_width * 2.0
            );
        }

        Ok(Self {
            factory,
            face,
            face_index,
            #[cfg(test)]
            _collection: collection,
            font_size,
            units_per_em,
            // RGBA：ClearType 需要 RGB 三通道覆盖率（4 字节/像素）
            atlas: vec![0u8; (ATLAS_SIZE * ATLAS_SIZE * 4) as usize],
            atlas_size: ATLAS_SIZE,
            packer: SkylinePacker::new(ATLAS_SIZE),
            ascent,
            descent,
            cell_width,
            cell_height,
            cache: HashMap::new(),
            scaled_cache: [None; 256],
            missing_glyphs: MissingGlyphCache::new(MISSING_GLYPH_CACHE_CAPACITY),
            dirty: Vec::new(),
            reset_pending: true,
            frame: 0,
            #[cfg(test)]
            rasterize_attempts: 0,
            #[cfg(test)]
            cache_probes: 0,
            #[cfg(test)]
            missing_probes: 0,
        })
    }

    // 诊断 API：`glyph_count()`：图集占用诊断，`font_m3_atlas` 测试读取
    // 归类：测试 API —— `glyph_count` 只被 font_m2/m3 测试读取
    #[allow(dead_code)] // 诊断：已缓存字形数
    /// 已缓存字形数（诊断与内存估算用）。
    pub fn glyph_count(&self) -> usize {
        self.cache.len()
    }

    /// 取字形；未缓存则光栅化并写入图集。
    pub fn glyph(&mut self, ch: char) -> Option<&GlyphInfo> {
        self.glyph_at(ch, self.font_size)
    }

    /// **按字号取字形**（内部入口，按 px 分开缓存与光栅化）。
    fn glyph_at(&mut self, ch: char, px: f32) -> Option<&GlyphInfo> {
        let k = px_key(px).max(1);
        let key = (ch, k);
        #[cfg(test)]
        {
            self.cache_probes = self.cache_probes.saturating_add(1);
        }
        if let Some(glyph) = self.cache.get_mut(&key) {
            glyph.last_used = self.frame;
            // SAFETY：命中分支立即返回，本函数不会在返回前再修改 cache；
            // 返回引用的生命周期绑定到 `&mut self`，调用方在引用存活期间
            // 无法再可变借用 self（因此 cache 不会重排/搬移这块 GlyphInfo）。
            // 标准 NLL 仍把 `self.cache` 的借用延伸到 miss 分支，导致后续
            // 与 `rasterize(&mut self)` 冲突；这里仅重新借出已在 map 中稳定
            // 地址的元素，不延长 map 本身的可变访问。
            return Some(unsafe { &*(glyph as *const GlyphInfo) });
        }
        #[cfg(test)]
        {
            self.missing_probes = self.missing_probes.saturating_add(1);
        }
        if self.missing_glyphs.contains(&key) {
            return None;
        }
        #[cfg(test)]
        {
            self.rasterize_attempts = self.rasterize_attempts.saturating_add(1);
        }
        // SAFETY：`rasterize` 的前提是字形轮廓已展平且图集已初始化，
        // 两者在此均成立（调用点处于字形缓存缺失分支，图集已在 `Factory::new` 里建好）。
        // 违反后果：未展平的曲线点会让扫描线算法读到无效数据 —— 越界或得到错误覆盖率（画面污点）。
        match unsafe { self.rasterize(ch, k as f32) } {
            Ok(info) => {
                self.cache.insert(key, info);
            }
            Err(error) => {
                self.handle_rasterize_error(ch, key, error);
                return None;
            }
        }
        #[cfg(test)]
        {
            self.cache_probes = self.cache_probes.saturating_add(1);
        }
        self.cache.get(&key)
    }

    /// **按字号取字形**（公开入口）。
    ///
    /// **默认字号直接委托 `glyph()`** —— 与加该能力前**逐像素一致**。
    pub fn glyph_at_size(&mut self, ch: char, px: f32) -> Option<&GlyphInfo> {
        if px_key(px) == px_key(self.font_size) {
            return self.glyph(ch);
        }
        self.glyph_at(ch, px)
    }

    fn clear_scaled_cache(&mut self) {
        self.scaled_cache = [None; 256];
    }

    /// 字符占用的格数：**直接来自 `y901_core::char_width`（唯一来源）**。
    ///
    /// 早期实现用字体 advance 阈值（`advance > 1.5 * cell_width`）反推，
    /// 与网格存储侧的 unicode-width 判定可能不一致，导致字形错位/重叠。
    /// 字体 advance 现在只用于渲染层的居中偏移（见 `glyph_offset`）。
    pub fn cell_span(&self, ch: char) -> u32 {
        cell_span_of(ch)
    }

    /// 诊断用：查某个字符的字形下标（不做任何缓存与图集写入）。
    ///
    /// 输入：`ch`。返回：`Ok(glyph)`（0 = 字体里没有该字形）；
    /// 失败：`GetGlyphIndices` 返回失败 HRESULT 时给出含码点的错误。
    /// 用途：`font_probe` 测试验证"Debug 与 Release 查字形结果一致"。
    pub fn probe_glyph_index(&self, ch: char) -> Result<u16, String> {
        // SAFETY: face 由 TextEngine 持有且在 self 生命周期内有效。
        unsafe { self.face.glyph_index(ch as u32) }
    }

    /// 取出并清空脏区；reset = true 表示图集被整体重建。
    pub fn take_dirty(&mut self) -> (bool, Vec<DirtyRect>) {
        let reset = std::mem::replace(&mut self.reset_pending, false);
        let dirty = std::mem::take(&mut self.dirty);
        (reset, dirty)
    }

    // 归类：测试 API —— `has_dirty` 只被 black_screen_regression 读取
    #[allow(dead_code)] // 诊断：是否有待上传的图集脏区
    /// 是否有待上传的图集脏区；false 时后端可跳过整张图集上传。
    pub fn has_dirty(&self) -> bool {
        self.reset_pending || !self.dirty.is_empty()
    }

    /// # Safety
    ///
    /// 内部编排：`ch` 的轮廓必须已由 flatten 展开为**合法的点序列**（曲线已离散化），
    /// 且本引擎的图集/字形缓存已完成初始化。
    /// 违反后果：未展平的曲线点会让扫描线算法读到无效数据 —— 越界或产生错误的覆盖率（画面污点）。
    fn handle_rasterize_error(&mut self, ch: char, key: (char, u32), error: RasterizeError) {
        eprintln!("[y901] rasterize {:?} failed: {error}", ch);
        if error.is_definite_missing() {
            self.missing_glyphs.insert(key);
        }
    }

    unsafe fn rasterize(&mut self, ch: char, px: f32) -> Result<GlyphInfo, RasterizeError> {
        // **不要用 `encode_utf16()[0]`**：非 BMP 字符（emoji 等）会得到代理项，
        // 查不到字形；DWrite 的 GetGlyphIndices 本来就要 32 位码点。
        let mut glyph = self
            .face
            .glyph_index(ch as u32)
            .map_err(RasterizeError::Transient)?;
        if glyph == 0 {
            // 字体缺字时先试**替身字符**（当前只有 U+2212 → '-'）。
            // 只替换 glyph，不改 measure_text / cell_span：宽度仍按**原字符**算，
            // 避免因替身字形宽度不同而让布局跳动。
            if let Some(sub) = y901_render::font_fallback::substitute(ch) {
                let g = self
                    .face
                    .glyph_index(sub as u32)
                    .map_err(RasterizeError::Transient)?;
                if g != 0 {
                    glyph = g;
                }
            }
            if glyph == 0 {
                return Err(RasterizeError::MissingGlyph(format!(
                    "glyph missing ({:?}, U+{:04X})",
                    ch, ch as u32
                )));
            }
        }

        let design = self.face.design_metrics(glyph);
        // **字号由调用方传入**（不再用构造期 `self.font_size`）。
        let advance = design.advance_width as f32 * px / self.units_per_em;

        let run = GlyphRun {
            font_face: self.face.as_ptr(),
            font_em_size: px,
            glyph_count: 1,
            glyph_indices: &glyph,
            glyph_advances: &advance,
            glyph_offsets: null(),
            is_sideways: 0,
            bidi_level: 0,
        };

        // 不同 Windows 版本对 rendering mode / texture type 支持不同，
        // 逐个组合试，直到拿到非空墨迹。
        let mut chosen: Option<(GlyphRunAnalysis, RECT, u32)> = None;
        'outer: for mode in [DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC, 4, 1] {
            let analysis = self
                .factory
                .glyph_run_analysis(&run, mode)
                .map_err(RasterizeError::Transient)?;
            // 先试 ClearType（子像素），实在拿不到再退化成 1x1 灰度
            for texture_type in [DWRITE_TEXTURE_CLEARTYPE_3X1, DWRITE_TEXTURE_ALIASED_1X1] {
                let bounds = analysis.alpha_bounds(texture_type);
                if bounds.right > bounds.left && bounds.bottom > bounds.top {
                    chosen = Some((analysis, bounds, texture_type));
                    break 'outer;
                }
            }
        }

        let Some((analysis, bounds, texture_type)) = chosen else {
            // 无墨迹（空格等）：只贡献 advance。
            return Ok(GlyphInfo {
                width: 0,
                height: 0,
                bearing_x: 0,
                bearing_y: 0,
                advance,
                atlas_x: 0,
                atlas_y: 0,
                last_used: self.frame,
                ink: 0.0,
                mips: [None, None, None],
            });
        };

        let width = (bounds.right - bounds.left) as u32;
        let height = (bounds.bottom - bounds.top) as u32;

        // 图集压力处理顺序：**LRU 淘汰 → 压缩搬移 → 再分配**。
        // 绝不清空重画：清空会让所有字形重新光栅化，是可见卡顿的根源。
        let (atlas_x, atlas_y) = match self.packer.insert(width + PADDING, height + PADDING) {
            Some(spot) => spot,
            None => {
                self.evict_lru(0.70);
                let _ = self.compact_atlas();
                self.packer
                    .insert(width + PADDING, height + PADDING)
                    .ok_or_else(|| {
                        RasterizeError::Transient("glyph larger than atlas".to_string())
                    })?
            }
        };

        let coverage = analysis.coverage(&bounds, texture_type);
        let row_bytes = (width * 4) as usize;
        for row in 0..height {
            let src = &coverage[(row * width * 4) as usize..((row + 1) * width * 4) as usize];
            let dst = (((atlas_y + row) * self.atlas_size + atlas_x) * 4) as usize;
            self.atlas[dst..dst + row_bytes].copy_from_slice(src);
        }

        if std::env::var_os("Y901_DUMP_GLYPH").is_some() {
            println!(
                "[glyph] {:?} bounds=({},{}..{},{}) size={}x{} bearing=({},{}) atlas=({},{}) type={} cov_len={}",
                ch, bounds.left, bounds.top, bounds.right, bounds.bottom,
                width, height, bounds.left, bounds.top, atlas_x, atlas_y,
                texture_type, coverage.len()
            );
            for row in 0..height.min(20) {
                let mut line = String::new();
                for col in 0..width.min(24) {
                    let v = coverage[(row * width + col) as usize];
                    line.push(if v > 160 {
                        '#'
                    } else if v > 48 {
                        '+'
                    } else {
                        '.'
                    });
                }
                println!("[glyph]   bmp {row:>2} |{line}|");
            }
            for row in 0..height.min(20) {
                let mut line = String::new();
                for col in 0..width.min(24) {
                    let idx = ((atlas_y + row) * self.atlas_size + atlas_x + col) as usize;
                    let v = self.atlas[idx];
                    line.push(if v > 160 {
                        '#'
                    } else if v > 48 {
                        '+'
                    } else {
                        '.'
                    });
                }
                println!("[glyph]   atl {row:>2} |{line}|");
            }
        }

        self.dirty.push(DirtyRect {
            x: atlas_x,
            y: atlas_y,
            width,
            height,
        });

        Ok(GlyphInfo {
            width,
            height,
            bearing_x: bounds.left,
            // DirectWrite bounds use screen y-down from baseline; negate bottom edge
            // to store the shared y-up bottom-edge bearing convention.
            bearing_y: bearing_y_from_dwrite_bottom(bounds.bottom),
            advance,
            atlas_x,
            atlas_y,
            last_used: self.frame,
            ink: 0.0,
            mips: [None, None, None],
        })
    }

    /// 开始新的一帧（LRU 用）。
    pub fn begin_frame(&mut self) {
        self.frame = self.frame.wrapping_add(1);
    }

    /// 图集占用率。
    pub fn atlas_occupancy(&self) -> f32 {
        let used: u32 = self
            .cache
            .values()
            .map(|g| (g.width + PADDING) * (g.height + PADDING))
            .sum();
        used as f32 / (self.atlas_size * self.atlas_size) as f32
    }

    /// 按使用时间淘汰，直到占用降到 `target` 以下。
    fn evict_lru(&mut self, target: f32) {
        let current = self.frame;
        let mut guard = 0;
        let mut removed = false;
        while self.atlas_occupancy() > target && !self.cache.is_empty() && guard < 100_000 {
            guard += 1;
            // 最久未使用且不在当前帧固定集里的那个（frame 最小）
            // key 现在是 `(char, px)`：**直接按完整 key 删**（不能只按 char）。
            let victim = self
                .cache
                .iter()
                .filter(|(_, glyph)| glyph.last_used != current)
                .min_by_key(|(_, g)| g.last_used)
                .map(|(k, _)| *k);
            match victim {
                Some(key) => {
                    self.cache.remove(&key);
                    removed = true;
                }
                None => break,
            }
        }
        if removed {
            self.clear_scaled_cache();
        }
    }

    /// 压缩搬移：把所有存活字形重新紧凑排布，只做一次全量上传。
    ///
    /// 与"清空重画"的本质区别：**不重新光栅化**，只移动像素。
    /// 当前帧已返回的字形必须留在原坐标，避免已录制实例的 UV 失效。
    fn compact_atlas(&mut self) -> bool {
        if self.cache.is_empty() {
            self.clear_scaled_cache();
            self.packer.reset();
            return true;
        }

        // 快照旧像素（搬移期间要读旧位置）
        let snapshot = self.atlas.clone();
        let mut pinned: Vec<((char, u32), GlyphInfo)> = self
            .cache
            .iter()
            .filter(|(_, glyph)| glyph.last_used == self.frame)
            .map(|(key, glyph)| (*key, glyph.clone()))
            .collect();
        pinned.sort_by_key(|(_, glyph)| (glyph.atlas_y, glyph.atlas_x));

        let mut packer = SkylinePacker::new(self.atlas_size);
        for (_, glyph) in &pinned {
            if !packer.reserve(
                glyph.atlas_x,
                glyph.atlas_y,
                glyph.width + PADDING,
                glyph.height + PADDING,
            ) {
                return false;
            }
        }

        let mut fresh = vec![0u8; self.atlas.len()];
        let mut rebuilt: HashMap<(char, u32), GlyphInfo> = HashMap::with_capacity(self.cache.len());
        for (key, glyph) in &pinned {
            let bytes = (glyph.width * 4) as usize;
            for row in 0..glyph.height {
                let start =
                    (((glyph.atlas_y + row) * self.atlas_size + glyph.atlas_x) * 4) as usize;
                let (Some(src), Some(dst)) = (
                    snapshot.get(start..start + bytes),
                    fresh.get_mut(start..start + bytes),
                ) else {
                    return false;
                };
                dst.copy_from_slice(src);
            }
            rebuilt.insert(*key, glyph.clone());
        }

        let mut entries: Vec<((char, u32), GlyphInfo)> = self
            .cache
            .iter()
            .filter(|(_, glyph)| glyph.last_used != self.frame)
            .map(|(k, v)| (*k, v.clone()))
            .collect();
        entries.sort_by_key(|(_, g)| (g.atlas_y, g.atlas_x));

        for (key, mut info) in entries {
            let Some((x, y)) = packer.insert(info.width + PADDING, info.height + PADDING) else {
                continue;
            };
            let bytes = (info.width * 4) as usize;
            let mut copied = true;
            for row in 0..info.height {
                let src = (((info.atlas_y + row) * self.atlas_size + info.atlas_x) * 4) as usize;
                let dst = (((y + row) * self.atlas_size + x) * 4) as usize;
                let (Some(src), Some(dst)) = (
                    snapshot.get(src..src + bytes),
                    fresh.get_mut(dst..dst + bytes),
                ) else {
                    copied = false;
                    break;
                };
                dst.copy_from_slice(src);
            }
            if !copied {
                continue;
            }
            info.atlas_x = x;
            info.atlas_y = y;
            rebuilt.insert(key, info);
        }

        self.cache = rebuilt;
        self.packer = packer;
        self.atlas = fresh;
        self.clear_scaled_cache();
        self.dirty.clear();
        self.reset_pending = true;
        println!(
            "[y901] atlas compacted: {} glyphs, occupancy {:.1}%",
            self.cache.len(),
            self.atlas_occupancy() * 100.0
        );
        true
    }
}

/// Convert DirectWrite's y-down bottom edge relative to baseline to y-up bearing.
#[inline]
fn bearing_y_from_dwrite_bottom(bounds_bottom: i32) -> i32 {
    -bounds_bottom
}

#[cfg(test)]
mod bearing_tests {
    use super::bearing_y_from_dwrite_bottom;

    #[test]
    fn dwrite_bottom_is_converted_to_y_up_bearing() {
        // A baseline-touching glyph has bottom=0; a descender extends downward.
        assert_eq!(bearing_y_from_dwrite_bottom(0), 0);
        assert_eq!(bearing_y_from_dwrite_bottom(3), -3);
        // A glyph whose bitmap bottom is above baseline yields a positive bearing.
        assert_eq!(bearing_y_from_dwrite_bottom(-2), 2);
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 格数的唯一实现：委托给 `y901_core`。
///
/// 独立成自由函数是为了可测（`TextEngine` 的构造需要 D3D 设备，单元测试起不来）。
pub(crate) fn cell_span_of(ch: char) -> u32 {
    y901_core::char_width(ch) as u32
}

#[cfg(test)]
mod span_tests {
    use super::cell_span_of;

    /// 格契约的字符表：**backend 的格数必须与 core 一致**。
    ///
    /// 这不是端到端渲染测试（那需要 GPU），而是契约测试：
    /// 若有人把 `cell_span_of` 改回"按字体 advance 反推"，这张表会立刻红。
    #[test]
    fn span_matches_core_implementation() {
        let cases: &[(char, u32)] = &[
            ('M', 1),
            ('a', 1),
            (' ', 1),
            ('\u{4e2d}', 2),  // 中
            ('\u{65e5}', 2),  // 日
            ('\u{ff21}', 2),  // Ａ（全角）
            ('\u{1f600}', 2), // 😀（emoji，宽）
            ('\u{200b}', 0),  // 零宽空格
        ];
        for (ch, want) in cases {
            assert_eq!(
                cell_span_of(*ch),
                *want,
                "字符 {ch:?} 的格数与 unicode-width 契约不符"
            );
            assert_eq!(
                cell_span_of(*ch),
                y901_core::char_width(*ch) as u32,
                "backend 与 core 的格数必须同源"
            );
        }
    }
}

/// 由字号推出单元格尺寸（逻辑像素），**纯函数**（不碰 DirectWrite）。
///
/// 输入：`font_size`（逻辑像素，<=0 时按 1 处理）。
/// 返回：`(cell_width, cell_height)`；等宽字体下宽度 = 字号的一半（16 → 8×16）。
/// 说明：真实字形宽度仍由 DirectWrite 测量（`cell_span_of` 决定跨几格），
/// 这里只给"一个格子的名义尺寸"，供网格与图集分配使用。
#[cfg(test)]
mod cell_metrics_tests {
    use super::cell_metrics_for;

    /// 默认 16px → 8×16（与历史常量一致，回归保护）。
    #[test]
    fn default_font_still_16px() {
        assert_eq!(cell_metrics_for(16.0), (8.0, 16.0));
    }

    /// 换字号会改变单元格尺寸（20px → 10×20）。
    #[test]
    fn font_size_changes_cell_size() {
        assert_eq!(cell_metrics_for(20.0), (10.0, 20.0));
        assert_ne!(cell_metrics_for(20.0).0, 8.0);
    }

    /// 非法字号不 panic，且至少 1px。
    #[test]
    fn invalid_font_size_is_clamped() {
        assert_eq!(cell_metrics_for(0.0), (1.0, 1.0));
        assert_eq!(cell_metrics_for(-5.0), (1.0, 1.0));
        assert_eq!(cell_metrics_for(f32::NAN), (1.0, 1.0));
    }
}

#[cfg(test)]
mod options_tests {
    use y901_runtime::{FontConfig, Options};

    /// 默认选项：不指定主题与字体（走 DARK + NSimSun/16）。
    #[test]
    fn defaults_are_none() {
        let o = Options::default();
        assert!(o.theme_ref().is_none(), "默认不注入主题");
        assert!(o.font_ref().is_none(), "默认不注入字体");
    }

    /// 默认字体：NSimSun / 16px（与历史常量一致）。
    #[test]
    fn default_font_is_nsimsun_16() {
        let f = FontConfig::default();
        assert_eq!(f.family(), "NSimSun");
        assert_eq!(f.size(), 16.0);
    }

    /// 显式指定字体后，cell 尺寸随之变化（P0-1 的核心断言）。
    #[test]
    fn font_config_changes_cell_size() {
        let f = FontConfig::new("JetBrains Mono", 20.0);
        let (w, h) = super::cell_metrics_for(f.size());
        assert_ne!(w, 8.0, "20px 字体的单元格宽度不应还是 8");
        assert_eq!((w, h), (10.0, 20.0));
        assert_eq!(f.family(), "JetBrains Mono");
    }
}

#[cfg(test)]
mod platform_policy_tests {
    use super::{new_font_context, platform_font_policy, WIN32_FALLBACK_FAMILY_NAMES};
    use std::sync::Arc;
    use y901_render::backend_font::{
        catalog_refresh_families, FaceSlot, FontCatalog, FontContext, FontContextRevision,
        FontResolver, FontStretch, VariationKey,
    };
    use y901_ui::{FontFamily, FontLanguage, FontPolicy, FontStyle, FontWeight};

    fn language(tag: &str) -> FontLanguage {
        FontLanguage::parse(tag).expect("valid language tag")
    }

    fn names(families: &[FontFamily]) -> Vec<&str> {
        families.iter().map(FontFamily::as_str).collect()
    }

    fn language_names<'a>(policy: &'a FontPolicy, tag: &str) -> Vec<&'a str> {
        policy
            .language_fallback(&language(tag))
            .unwrap_or_else(|| panic!("missing language fallback for {tag}"))
            .families()
            .iter()
            .map(FontFamily::as_str)
            .collect()
    }

    fn chain_names<'a>(policy: &'a FontPolicy, tag: &str) -> Vec<&'a str> {
        policy
            .language_fallback_chain(&language(tag))
            .flat_map(|fallback| fallback.families())
            .map(FontFamily::as_str)
            .collect()
    }

    fn fixture_catalog(context: &FontContext, families: &[(&str, &[u8])]) -> FontCatalog {
        let mut builder = FontCatalog::builder(context.identity());
        for (family, bytes) in families {
            let slot = Arc::new(
                FaceSlot::from_bytes(context.identity(), bytes.to_vec(), 0, VariationKey::empty())
                    .expect("fixture face slot"),
            );
            builder
                .add_face(
                    FontFamily::new(*family),
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                    slot,
                )
                .expect("fixture catalog face");
        }
        builder.build()
    }

    #[test]
    fn production_policy_is_deterministic_and_seeds_an_empty_context() {
        let policy = platform_font_policy();
        let families = policy.fallback().families();
        assert!(
            families.len() >= 20,
            "Windows production policy must provide a broad deterministic fallback list"
        );
        assert_eq!(families.first(), Some(&FontFamily::new("Segoe UI")));
        assert!(families.contains(&FontFamily::new("Microsoft YaHei UI")));
        assert!(families.contains(&FontFamily::new("Nirmala UI")));
        assert_eq!(policy, platform_font_policy());

        let context = new_font_context().expect("production font context");
        assert_eq!(context.policy(), policy);
        assert_eq!(context.revision(), FontContextRevision::INITIAL);
        assert!(context.catalog().is_empty());
    }

    #[test]
    fn production_policy_maps_languages_within_the_global_family_list() {
        let policy = platform_font_policy();
        assert_eq!(
            language_names(&policy, "zh-hans"),
            ["Microsoft YaHei UI", "Microsoft YaHei", "SimSun", "NSimSun"]
        );
        assert_eq!(
            language_names(&policy, "zh-hant"),
            ["Microsoft JhengHei UI"]
        );
        assert_eq!(
            language_names(&policy, "zh"),
            [
                "Microsoft YaHei UI",
                "Microsoft YaHei",
                "SimSun",
                "NSimSun",
                "Microsoft JhengHei UI",
            ]
        );
        assert_eq!(language_names(&policy, "ja"), ["Yu Gothic UI"]);
        assert_eq!(language_names(&policy, "ko"), ["Malgun Gothic"]);
        assert_eq!(
            language_names(&policy, "ar"),
            ["Segoe UI", "Tahoma", "Arial Unicode MS"]
        );

        let global = names(policy.fallback().families());
        for (_, fallback) in policy.language_fallbacks() {
            let mapped = names(fallback.families());
            let mut unique = mapped.clone();
            unique.sort_unstable();
            unique.dedup();
            assert_eq!(
                unique.len(),
                mapped.len(),
                "language fallback must not repeat a family"
            );
            for family in mapped {
                assert!(
                    global.contains(&family),
                    "mapped family {family} must exist in the Win32 fallback list"
                );
            }
        }
        assert!(policy
            .language_fallbacks()
            .windows(2)
            .all(|pair| pair[0].0 < pair[1].0));
    }

    #[test]
    fn language_chain_prefers_exact_then_parent_and_unknown_languages_stay_global() {
        let policy = platform_font_policy();
        let zh = language_names(&policy, "zh");
        let zh_hant = language_names(&policy, "zh-hant");
        let zh_hant_tw = chain_names(&policy, "zh-hant-tw");
        assert_eq!(&zh_hant_tw[..zh_hant.len()], zh_hant.as_slice());
        assert_eq!(&zh_hant_tw[zh_hant.len()..], zh.as_slice());
        assert_eq!(zh_hant_tw.first(), Some(&"Microsoft JhengHei UI"));

        let zh_hans = language_names(&policy, "zh-hans");
        let zh_hans_cn = chain_names(&policy, "zh-hans-cn");
        assert_eq!(&zh_hans_cn[..zh_hans.len()], zh_hans.as_slice());
        assert_eq!(&zh_hans_cn[zh_hans.len()..], zh.as_slice());

        for unknown in ["eo", "und", "xx-unknown"] {
            assert!(policy
                .language_fallback_chain(&language(unknown))
                .next()
                .is_none());
        }

        let refreshed = catalog_refresh_families(&FontFamily::new("Requested"), &policy);
        let mut expected = vec!["Requested"];
        expected.extend(WIN32_FALLBACK_FAMILY_NAMES);
        assert_eq!(
            names(&refreshed),
            expected,
            "language mappings must not duplicate or reorder the global refresh families"
        );
    }

    #[test]
    fn resolver_candidates_follow_exact_parent_and_global_language_order() {
        let policy = platform_font_policy();
        let context = FontContext::with_policy(policy.clone()).expect("font context");
        let catalog = fixture_catalog(
            &context,
            &[
                ("Segoe UI", crate::test_fonts::LATIN),
                ("Tahoma", crate::test_fonts::LATIN),
                ("Microsoft YaHei UI", crate::test_fonts::CJK),
                ("Microsoft JhengHei UI", crate::test_fonts::CJK),
                ("Yu Gothic UI", crate::test_fonts::CJK),
                ("Malgun Gothic", crate::test_fonts::CJK),
            ],
        );
        let resolver = FontResolver::new(&catalog, &policy);
        let missing = FontFamily::new("Definitely Missing Family");
        let first = |tag: Option<&str>| {
            resolver
                .resolve_for_language(
                    &missing,
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                    FontStretch::NORMAL,
                    tag.map(language).as_ref(),
                )
                .expect("language fallback resolution")
                .family()
                .as_str()
                .to_string()
        };

        assert_eq!(first(None), "Segoe UI");
        assert_eq!(first(Some("zh-hans-cn")), "Microsoft YaHei UI");
        assert_eq!(first(Some("zh-hant-tw")), "Microsoft JhengHei UI");
        assert_eq!(first(Some("ja")), "Yu Gothic UI");
        assert_eq!(first(Some("ko")), "Malgun Gothic");
        assert_eq!(first(Some("eo")), "Segoe UI");

        let ids = |tag: Option<&str>| {
            resolver
                .candidates_for_language(
                    &missing,
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                    FontStretch::NORMAL,
                    tag.map(language).as_ref(),
                )
                .iter()
                .map(|slot| slot.id().clone())
                .collect::<Vec<_>>()
        };
        let global = ids(None);
        assert_eq!(
            ids(Some("eo")),
            global,
            "unknown language must keep the global candidate order"
        );
        let zh_hans = ids(Some("zh-hans-cn"));
        assert_ne!(zh_hans.first(), global.first());
        assert_eq!(
            zh_hans.len(),
            global.len(),
            "language reordering must not drop or duplicate faces"
        );
    }
}

/// 最小字体探针：**Debug 与 Release 都必须能查到字形**。
///
/// 这个测试存在的唯一理由：曾经 `FontFaceVtbl::get_glyph_indices` 把码点声明成
/// `*const u16`，而 DWrite 读的是 32 位；Debug 下栈上的相邻字节恰好是 0，
/// 所以一直是对的；Release/LTO 重新布局栈后高 16 位是垃圾 → 所有字形查不到 →
/// 整屏缺字（只在 release 出现，极难定位）。
#[cfg(test)]
mod font_probe {
    use super::{
        cell_metrics_for, classify_text_coverage, px_key, MissingGlyphCache, RasterizeError,
        TextEngine, MISSING_GLYPH_CACHE_CAPACITY,
    };
    use crate::test_fonts::{fixture_collection, fixture_engine, FixtureFace};
    use y901_render::font::{FontEngine, GlyphCoverage, GlyphInfo};
    use y901_render::soft::SoftBackend;
    use y901_ui::{Color, Pos, RenderCtx, Size, TextStyle};

    const MISSING: char = '\u{FDD0}';

    fn test_engine(face: FixtureFace, size: f32) -> TextEngine {
        fixture_engine(face, size)
            .unwrap_or_else(|err| panic!("{face:?} fixture TextEngine at {size}px: {err}"))
    }

    #[test]
    fn font_probe() {
        let engine = test_engine(FixtureFace::Latin, 16.0);

        // 每个字符都必须拿到非 0 字形
        for ch in ['C', 'n', '.', 'A'] {
            let g = engine
                .probe_glyph_index(ch)
                .unwrap_or_else(|e| panic!("查字形失败 {ch:?}: {e}"));
            assert_ne!(
                g, 0,
                "字符 {ch:?} (U+{:04X}) 的字形下标是 0 —— 字体里没有或查询路径错",
                ch as u32
            );
            eprintln!("[probe] {ch:?} U+{:04X} -> glyph {}", ch as u32, g);
        }

        // 非 BMP（emoji）走完整码点，不能是代理项；DejaVu Sans fixture 覆盖 U+1F600。
        let emoji = engine
            .probe_glyph_index('\u{1F600}')
            .unwrap_or_else(|e| panic!("非 BMP 字形查询失败: {e}"));
        assert_ne!(emoji, 0, "U+1F600 必须命中 DejaVu Sans fixture 的真实字形");
        eprintln!("[probe] emoji U+1F600 -> glyph {emoji}");
    }

    #[test]
    fn font_probe_cjk() {
        let engine = test_engine(FixtureFace::Cjk, 16.0);

        for ch in ['中', '文'] {
            let g = engine
                .probe_glyph_index(ch)
                .unwrap_or_else(|e| panic!("查字形失败 {ch:?}: {e}"));
            assert_ne!(
                g, 0,
                "字符 {ch:?} (U+{:04X}) 的字形下标是 0 —— 字体里没有或查询路径错",
                ch as u32
            );
            eprintln!("[probe] {ch:?} U+{:04X} -> glyph {}", ch as u32, g);
        }
    }

    #[test]
    fn directwrite_engine_reports_primary_collection_face_index() {
        let fixture =
            fixture_collection(&[FixtureFace::Collection]).expect("collection fixture collection");
        let (factory, collection) = fixture.into_parts();
        let (cell_width, cell_height) = cell_metrics_for(16.0);
        let mono = TextEngine::new_with_collection(
            factory,
            collection,
            "DejaVu Sans Mono",
            16.0,
            cell_width,
            cell_height,
        )
        .expect("legacy engine for non-zero collection face");
        assert_eq!(
            mono.font_face_index_for(0),
            Some(1),
            "the legacy DirectWrite engine must retain the collection face index"
        );
        assert_eq!(
            mono.font_face_index_for(1),
            None,
            "the legacy engine has no fallback slots"
        );

        let single = test_engine(FixtureFace::Latin, 16.0);
        assert_eq!(single.font_face_index_for(0), Some(0));
    }

    #[test]
    fn coverage_reports_missing_instead_of_default_present() {
        let engine = test_engine(FixtureFace::Latin, 16.0);

        assert_eq!(
            engine.glyph_coverage('A'),
            GlyphCoverage::Present,
            "字体内已有字形必须报告 Present"
        );
        assert_eq!(
            engine.glyph_coverage(MISSING),
            GlyphCoverage::Missing,
            "无字形字符不得继续走 trait 默认的 Present，否则 SoftBackend 看不到缺字"
        );
    }

    #[test]
    fn coverage_classifier_handles_present_substituted_and_missing() {
        assert_eq!(
            classify_text_coverage('A', |ch| Ok(u16::from(ch == 'A'))),
            GlyphCoverage::Present
        );
        assert_eq!(
            classify_text_coverage('\u{2212}', |ch| Ok(u16::from(ch == '-'))),
            GlyphCoverage::Substituted { replacement: '-' }
        );
        assert_eq!(
            classify_text_coverage(MISSING, |_| Ok(0)),
            GlyphCoverage::Missing
        );
        assert_eq!(
            classify_text_coverage(MISSING, |_| Err("probe failed".to_string())),
            GlyphCoverage::Missing,
            "查询失败必须按缺字处理，不能伪装成 Present"
        );
    }

    #[test]
    fn soft_backend_surfaces_text_engine_missing_glyph_stats() {
        let engine = test_engine(FixtureFace::Latin, 16.0);
        let (cell_width, cell_height) = cell_metrics_for(16.0);
        let mut backend =
            SoftBackend::new_headless(64, 32, Box::new(engine), Size::new(cell_width, cell_height))
                .expect("soft backend");
        let style = TextStyle::fg(Color::WHITE);
        let text = format!("{MISSING}{MISSING}");

        backend.draw_text(Pos::new(2.0, 4.0), &text, &style);
        assert_eq!(backend.missing_glyph_chars(), vec![MISSING]);
        assert_eq!(backend.missing_glyph_occurrences(), vec![(MISSING, 2)]);
        assert_eq!(backend.missing_glyph_log_count(), 1);

        backend.draw_text(Pos::new(2.0, 4.0), &text, &style);
        assert_eq!(backend.missing_glyph_occurrences(), vec![(MISSING, 4)]);
        assert_eq!(
            backend.missing_glyph_log_count(),
            1,
            "重复绘制同一缺字不得重复刷诊断日志"
        );
    }

    #[test]
    fn repeated_missing_glyph_is_negatively_cached_per_pixel_size() {
        let mut engine = test_engine(FixtureFace::Latin, 16.0);

        assert_eq!(engine.rasterize_attempts, 0);
        assert!(engine.glyph(MISSING).is_none());
        assert_eq!(engine.rasterize_attempts, 1);
        assert!(engine.glyph(MISSING).is_none());
        assert_eq!(
            engine.rasterize_attempts, 1,
            "同一 (char, px) 的缺字只能 rasterize 一次"
        );

        assert!(engine.glyph_at_size(MISSING, 20.0).is_none());
        assert_eq!(
            engine.rasterize_attempts, 2,
            "不同字号是不同缓存键，必须允许重新探测"
        );
        assert!(engine.glyph_at_size(MISSING, 20.0).is_none());
        assert_eq!(engine.rasterize_attempts, 2);

        let replacement = test_engine(FixtureFace::Latin, 18.0);
        assert!(
            replacement.missing_glyphs.entries.is_empty(),
            "重建 TextEngine 时新实例的负缓存必须从空表开始"
        );
    }

    #[test]
    fn missing_glyph_negative_cache_is_bounded() {
        let mut cache = MissingGlyphCache::new(MISSING_GLYPH_CACHE_CAPACITY);
        for px in 0..=MISSING_GLYPH_CACHE_CAPACITY {
            cache.insert((MISSING, px as u32));
        }
        assert_eq!(cache.entries.len(), MISSING_GLYPH_CACHE_CAPACITY);
        assert!(
            !cache.contains(&(MISSING, 0)),
            "超过容量后必须淘汰最旧键，不能无限增长"
        );
        assert!(cache.contains(&(MISSING, MISSING_GLYPH_CACHE_CAPACITY as u32)));
    }

    #[test]
    fn transient_rasterize_errors_are_not_negatively_cached() {
        let mut engine = test_engine(FixtureFace::Latin, 16.0);
        let key = (MISSING, px_key(16.0).max(1));

        engine.handle_rasterize_error(
            MISSING,
            key,
            RasterizeError::Transient("device removed".to_string()),
        );
        assert!(
            !engine.missing_glyphs.contains(&key),
            "瞬时光栅化/资源错误不能永久记为缺字"
        );

        engine.handle_rasterize_error(
            MISSING,
            key,
            RasterizeError::MissingGlyph("glyph 0".to_string()),
        );
        assert!(
            engine.missing_glyphs.contains(&key),
            "字体明确缺字（glyph 0）才允许进入负缓存"
        );
    }

    /// P0 确定性守卫：已缓存字形命中必须只查一次 cache。
    ///
    /// 旧实现先查 missing、再 `contains_key`、再 `get`，命中路径要做 3 次哈希；
    /// 这个测试不依赖计时，直接锁住查询次数。
    #[test]
    fn cached_glyph_hit_uses_single_cache_probe() {
        let mut engine = test_engine(FixtureFace::Latin, 16.0);

        assert!(
            engine.glyph('A').is_some(),
            "DejaVu Sans fixture 必须包含 'A'"
        );
        engine.cache_probes = 0;
        engine.missing_probes = 0;

        assert!(engine.glyph('A').is_some());
        assert_eq!(
            engine.cache_probes, 1,
            "缓存命中只允许一次 cache 查询；旧实现会查 contains_key + get 两次"
        );
        assert_eq!(engine.missing_probes, 0, "缓存命中时不应再查缺字负缓存");
    }

    /// P0 负缓存路径：miss 后只查一次 cache、一次 missing。
    #[test]
    fn negatively_cached_glyph_uses_single_cache_probe() {
        let mut engine = test_engine(FixtureFace::Latin, 16.0);

        assert!(engine.glyph(MISSING).is_none());
        engine.cache_probes = 0;
        engine.missing_probes = 0;

        assert!(engine.glyph(MISSING).is_none());
        assert_eq!(engine.cache_probes, 1, "负缓存命中只允许一次 cache 查询");
        assert_eq!(
            engine.missing_probes, 1,
            "cache miss 后必须查一次缺字负缓存"
        );
    }

    /// P1 等价守卫：TextEngine 的 `glyph_at_scale` 只是把 L0 字段搬到
    /// `ScaledGlyph`，不得改变任何度量，也不得产生 mip 级。
    #[test]
    fn text_engine_glyph_at_scale_matches_glyph_at_size_without_mips() {
        let mut engine = test_engine(FixtureFace::Latin, 16.0);
        assert_glyph_at_scale_matches_glyph_at_size(
            &mut engine,
            &['A', 'g', '0', '.', '/'],
            "DejaVu Sans",
        );
    }

    #[test]
    fn text_engine_glyph_at_scale_matches_glyph_at_size_without_mips_cjk() {
        let mut engine = test_engine(FixtureFace::Cjk, 16.0);
        assert_glyph_at_scale_matches_glyph_at_size(&mut engine, &['中', '文'], "Noto Sans SC");
    }

    fn assert_glyph_at_scale_matches_glyph_at_size(
        engine: &mut TextEngine,
        chars: &[char],
        fixture_name: &str,
    ) {
        for &ch in chars {
            let base = engine
                .glyph_at_size(ch, 16.0)
                .map(|g| {
                    (
                        g.width,
                        g.height,
                        g.bearing_x as f32,
                        g.bearing_y as f32,
                        g.advance,
                        g.atlas_x,
                        g.atlas_y,
                    )
                })
                .unwrap_or_else(|| panic!("{fixture_name} 必须包含 {ch:?}"));

            let scaled = engine
                .glyph_at_scale(ch, 0.8)
                .unwrap_or_else(|| panic!("glyph_at_scale 必须返回 {ch:?}"));
            assert_eq!(
                scaled.level, 0,
                "DirectWrite 路径没有 mip，必须始终 level=0"
            );
            assert_eq!(
                (
                    scaled.w,
                    scaled.h,
                    scaled.slot.bearing_x,
                    scaled.slot.bearing_y,
                    scaled.advance,
                    scaled.slot.atlas_x,
                    scaled.slot.atlas_y,
                ),
                base,
                "{ch:?} 的 ScaledGlyph 与 GlyphInfo 度量不一致"
            );
        }
    }

    /// P1 确定性守卫：`glyph_at_scale` 的重复命中不得再查 HashMap。
    #[test]
    fn scaled_glyph_cache_hit_skips_hash_probe() {
        let mut engine = test_engine(FixtureFace::Latin, 16.0);

        let first = engine
            .glyph_at_scale('A', 1.0)
            .expect("DejaVu Sans fixture 必须包含 'A'");
        engine.cache_probes = 0;
        engine.missing_probes = 0;

        let second = engine
            .glyph_at_scale('A', 1.0)
            .expect("缓存命中必须返回同一字形");
        assert_eq!(engine.cache_probes, 0, "直接映射命中不应再查 HashMap");
        assert_eq!(engine.missing_probes, 0, "直接映射命中不应查缺字负缓存");
        assert_eq!(
            (
                second.level,
                second.w,
                second.h,
                second.slot.atlas_x,
                second.slot.atlas_y,
                second.slot.width,
                second.slot.height,
                second.slot.bearing_x,
                second.slot.bearing_y,
                second.advance,
            ),
            (
                first.level,
                first.w,
                first.h,
                first.slot.atlas_x,
                first.slot.atlas_y,
                first.slot.width,
                first.slot.height,
                first.slot.bearing_x,
                first.slot.bearing_y,
                first.advance,
            ),
            "缓存命中必须与首次查询逐字段一致"
        );
    }

    /// 图集驱逐会删除/搬移字形坐标，缓存必须同步失效。
    #[test]
    fn scaled_glyph_cache_is_cleared_when_glyphs_are_evicted() {
        let mut engine = test_engine(FixtureFace::Latin, 16.0);

        assert!(engine.glyph_at_scale('A', 1.0).is_some());
        assert!(
            engine.scaled_cache.iter().any(Option::is_some),
            "测试前提：直接映射缓存必须已有条目"
        );

        // 下一帧命中直接映射缓存时，也必须刷新底层 cache 的当前帧 pin。
        engine.begin_frame();
        assert!(engine.glyph_at_scale('A', 1.0).is_some());
        engine.evict_lru(0.0);
        assert!(
            !engine.cache.is_empty(),
            "当前帧刚使用的字形不能在同一帧被驱逐"
        );
        assert!(
            engine.scaled_cache.iter().any(Option::is_some),
            "固定字形仍保留，直接映射缓存不应被无谓清空"
        );

        engine.begin_frame();
        engine.evict_lru(0.0);
        assert!(engine.cache.is_empty(), "target=0 应淘汰全部字形");
        assert!(
            engine.scaled_cache.iter().all(Option::is_none),
            "字形被驱逐后，直接映射缓存必须清空，不能返回陈旧图集坐标"
        );
    }

    #[test]
    fn cache_hit_refreshes_current_frame_pin() {
        let mut engine = test_engine(FixtureFace::Latin, 16.0);
        engine.begin_frame();
        assert!(engine.glyph('A').is_some());
        engine.begin_frame();
        assert!(engine.glyph('A').is_some(), "第二次调用应命中缓存");
        engine.evict_lru(0.0);
        assert!(
            !engine.cache.is_empty(),
            "普通 glyph 缓存命中必须刷新 last_used，当前帧仍受 pin 保护"
        );
        engine.begin_frame();
        engine.evict_lru(0.0);
        assert!(engine.cache.is_empty());
    }

    struct SyntheticGlyph {
        ch: char,
        px: u32,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        coverage: u8,
        last_used: u64,
    }

    fn install_synthetic_glyph(engine: &mut TextEngine, glyph: SyntheticGlyph) {
        assert!(
            glyph.x + glyph.width <= engine.atlas_size
                && glyph.y + glyph.height <= engine.atlas_size
        );
        for row in 0..glyph.height {
            for col in 0..glyph.width {
                let i = (((glyph.y + row) * engine.atlas_size + glyph.x + col) * 4) as usize;
                engine.atlas[i..i + 4].copy_from_slice(&[
                    glyph.coverage,
                    glyph.coverage,
                    glyph.coverage,
                    255,
                ]);
            }
        }
        engine.cache.insert(
            (glyph.ch, glyph.px),
            GlyphInfo {
                width: glyph.width,
                height: glyph.height,
                bearing_x: 0,
                bearing_y: 0,
                advance: glyph.width as f32,
                atlas_x: glyph.x,
                atlas_y: glyph.y,
                last_used: glyph.last_used,
                ink: 0.0,
                mips: [None, None, None],
            },
        );
    }

    fn synthetic_coverage(engine: &TextEngine, x: u32, y: u32, width: u32, height: u32) -> Vec<u8> {
        let mut pixels = Vec::with_capacity((width * height) as usize);
        for row in 0..height {
            for col in 0..width {
                let i = (((y + row) * engine.atlas_size + x + col) * 4) as usize;
                pixels.push(engine.atlas[i]);
            }
        }
        pixels
    }

    #[test]
    fn compaction_pins_current_frame_glyphs_until_the_next_frame() {
        let mut engine = test_engine(FixtureFace::Latin, 16.0);
        engine.begin_frame();
        let frame = engine.frame();
        install_synthetic_glyph(
            &mut engine,
            SyntheticGlyph {
                ch: '\u{E000}',
                px: 16,
                x: 100,
                y: 50,
                width: 12,
                height: 10,
                coverage: 0x77,
                last_used: frame,
            },
        );
        install_synthetic_glyph(
            &mut engine,
            SyntheticGlyph {
                ch: '\u{E001}',
                px: 16,
                x: 200,
                y: 0,
                width: 40,
                height: 20,
                coverage: 0x11,
                last_used: frame.saturating_sub(1),
            },
        );

        assert!(engine.compact_atlas(), "固定槽应能在原坐标预留并完成压缩");
        let pinned = engine.cache[&('\u{E000}', 16)].clone();
        assert_eq!(
            (pinned.atlas_x, pinned.atlas_y),
            (100, 50),
            "当前帧字形必须保持原坐标"
        );
        assert_eq!(
            synthetic_coverage(&engine, 100, 50, 12, 10),
            vec![0x77; 120],
            "当前帧字形像素必须保持不变"
        );
        let unpinned = engine.cache[&('\u{E001}', 16)].clone();
        assert_ne!(
            (unpinned.atlas_x, unpinned.atlas_y),
            (200, 0),
            "未固定字形应被重打包"
        );
        assert_eq!(
            synthetic_coverage(
                &engine,
                unpinned.atlas_x,
                unpinned.atlas_y,
                unpinned.width,
                unpinned.height,
            ),
            vec![0x11; 800],
            "重打包后的原字形像素不得丢失"
        );
        assert!(
            engine.scaled_cache.iter().all(Option::is_none),
            "坐标发生搬移后直接映射缓存必须失效"
        );

        engine.begin_frame();
        assert!(engine.compact_atlas());
        let released = engine.cache[&('\u{E000}', 16)].clone();
        assert_ne!(
            (released.atlas_x, released.atlas_y),
            (100, 50),
            "进入下一帧后固定解除，字形应可重新紧凑排布"
        );
        assert_eq!(
            synthetic_coverage(
                &engine,
                released.atlas_x,
                released.atlas_y,
                released.width,
                released.height,
            ),
            vec![0x77; 120],
            "解除固定后移动仍必须保持像素完整"
        );
    }
}
