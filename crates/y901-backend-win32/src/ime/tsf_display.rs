//! 有界的 TSF `GUID_PROP_ATTRIBUTE` 读取器。
//!
//! 读取必须在 `ITfEditSession::DoEditSession` 中完成：先通过 `ITfProperty`
//! 枚举组合范围内的属性段，再对每个非空值通过 `ITfCategoryMgr` 和
//! `ITfDisplayAttributeMgr` 解析显示属性。这里的任何 COM 失败、异常范围或
//! 超限枚举都会返回错误，由调用方发布空 metadata，而不是猜测或保留陈旧值。

use std::cell::RefCell;
use std::ptr;
use std::rc::Rc;

use windows::core::{implement, IUnknown, Interface, Result as WinResult};
use windows::Win32::Foundation::{E_UNEXPECTED, S_OK};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Variant::{VariantClear, VARIANT, VT_EMPTY, VT_I4};
use windows::Win32::UI::TextServices::{
    CLSID_TF_CategoryMgr, CLSID_TF_DisplayAttributeMgr, IEnumTfRanges, ITfCategoryMgr, ITfContext,
    ITfDisplayAttributeInfo, ITfDisplayAttributeMgr, ITfEditSession, ITfEditSession_Impl, ITfRange,
    ITfRangeACP, GUID_PROP_ATTRIBUTE, TF_DA_COLOR, TF_DISPLAYATTRIBUTE, TF_ES_READ, TF_ES_SYNC,
};
use windows_sys::Win32::Graphics::Gdi::GetSysColor;

use super::tsf_metadata::{
    colorref_to_rgb24, valid_system_color_index, TsfAttributeRange, TsfCompositionMetadata,
    TsfDisplayAttribute, TsfDisplayColor, TSF_ATTR_FIXEDCONVERTED, TSF_ATTR_OTHER,
    TSF_COLOR_COLORREF, TSF_COLOR_NONE, TSF_COLOR_SYSCOLOR, TSF_LINE_NONE, TSF_LINE_SQUIGGLE,
};

pub(super) const MAX_TSF_ATTRIBUTE_RANGES: usize = 128;

fn metadata_error() -> windows::core::Error {
    windows::core::Error::from_hresult(E_UNEXPECTED)
}

pub(super) fn create_metadata_managers() -> (Option<ITfCategoryMgr>, Option<ITfDisplayAttributeMgr>)
{
    // SAFETY: COM 已由当前 UI 线程的 TSF 会话初始化；CLSID 是系统 TSF 服务。
    let category_mgr: WinResult<ITfCategoryMgr> = unsafe {
        CoCreateInstance(
            &CLSID_TF_CategoryMgr,
            None::<&IUnknown>,
            CLSCTX_INPROC_SERVER,
        )
    };
    // SAFETY: 同上；显示属性管理器失败时调用方保留 TSF 文本路径并发布空 metadata。
    let display_attribute_mgr: WinResult<ITfDisplayAttributeMgr> = unsafe {
        CoCreateInstance(
            &CLSID_TF_DisplayAttributeMgr,
            None::<&IUnknown>,
            CLSCTX_INPROC_SERVER,
        )
    };
    (category_mgr.ok(), display_attribute_mgr.ok())
}

struct TsfMetadataEditSession {
    context: ITfContext,
    target_range: ITfRange,
    category_mgr: ITfCategoryMgr,
    display_attribute_mgr: ITfDisplayAttributeMgr,
    result: Rc<RefCell<Option<TsfCompositionMetadata>>>,
}

#[implement(ITfEditSession, Agile = false)]
struct TsfMetadataEditSessionCom {
    inner: TsfMetadataEditSession,
}

impl ITfEditSession_Impl for TsfMetadataEditSessionCom_Impl {
    fn DoEditSession(&self, edit_cookie: u32) -> WinResult<()> {
        let metadata = read_property_metadata(
            &self.inner.context,
            edit_cookie,
            &self.inner.target_range,
            &self.inner.category_mgr,
            &self.inner.display_attribute_mgr,
        )?;
        let mut slot = self
            .inner
            .result
            .try_borrow_mut()
            .map_err(|_| metadata_error())?;
        *slot = Some(metadata);
        Ok(())
    }
}

/// 在同步只读 edit session 中读取当前组合范围的显示属性。
///
/// 任何拒绝、异步结果或解析失败都返回空 metadata；这里不伪造 clause 区间。
pub(super) fn request_composition_metadata(
    context: &ITfContext,
    client_id: u32,
    target_range: &ITfRange,
    category_mgr: &ITfCategoryMgr,
    display_attribute_mgr: &ITfDisplayAttributeMgr,
) -> TsfCompositionMetadata {
    let result = Rc::new(RefCell::new(None));
    let session: ITfEditSession = TsfMetadataEditSessionCom {
        inner: TsfMetadataEditSession {
            context: context.clone(),
            target_range: target_range.clone(),
            category_mgr: category_mgr.clone(),
            display_attribute_mgr: display_attribute_mgr.clone(),
            result: result.clone(),
        },
    }
    .into();
    // SAFETY: context/client_id 来自本线程 TSF 会话，session 是有效的 COM 对象；
    // RequestEditSession 同步执行时不会借用 Rust 状态单元格。
    let request =
        unsafe { context.RequestEditSession(client_id, &session, TF_ES_SYNC | TF_ES_READ) };
    match request {
        Ok(hr) if hr == S_OK => result
            .try_borrow()
            .ok()
            .and_then(|slot| slot.clone())
            .unwrap_or_default(),
        _ => TsfCompositionMetadata::default(),
    }
}

fn read_property_metadata(
    context: &ITfContext,
    edit_cookie: u32,
    target_range: &ITfRange,
    category_mgr: &ITfCategoryMgr,
    display_attribute_mgr: &ITfDisplayAttributeMgr,
) -> WinResult<TsfCompositionMetadata> {
    let target = checked_extent(target_range)?;
    if target.1 <= target.0 {
        return Ok(TsfCompositionMetadata::default());
    }
    // SAFETY: context 与 edit_cookie 来自当前只读 edit session。
    let property = unsafe { context.GetProperty(&GUID_PROP_ATTRIBUTE) }?;
    // SAFETY: property 是本 context 返回的有效属性接口。
    if unsafe { property.GetType() }? != GUID_PROP_ATTRIBUTE {
        return Err(metadata_error());
    }
    let mut enumeration: Option<IEnumTfRanges> = None;
    // SAFETY: target_range 限制枚举到当前组合；ppenum 指向本栈帧有效槽位。
    unsafe { property.EnumRanges(edit_cookie, &mut enumeration, target_range) }?;
    let Some(enumeration) = enumeration else {
        return Ok(TsfCompositionMetadata::default());
    };

    let mut collector = TsfMetadataCollector::new(target);
    loop {
        let mut item: [Option<ITfRange>; 1] = [None];
        let mut fetched = 0u32;
        // SAFETY: enumeration 有效，item 长度为 1，fetched 指向本栈帧局部变量。
        unsafe { enumeration.Next(&mut item, &mut fetched) }?;
        if fetched == 0 {
            break;
        }
        if fetched != 1 {
            return Err(metadata_error());
        }
        let Some(range) = item[0].take() else {
            return Err(metadata_error());
        };
        if collector.seen_ranges() >= MAX_TSF_ATTRIBUTE_RANGES {
            return Err(metadata_error());
        }
        let extent = checked_extent(&range)?;
        // SAFETY: property 和 range 来自同一 context/edit session。
        let mut value = unsafe { property.GetValue(edit_cookie, &range) }?;
        let atom = decode_property_variant(&mut value)?;
        let attribute = match atom {
            Some(atom) => Some(resolve_display_attribute(
                category_mgr,
                display_attribute_mgr,
                atom,
            )?),
            None => None,
        };
        collector.record(extent, attribute)?;
    }
    Ok(collector.finish())
}

pub(super) fn checked_extent(range: &ITfRange) -> WinResult<(i32, i32)> {
    let acp = range.cast::<ITfRangeACP>().map_err(|_| metadata_error())?;
    let mut anchor = 0i32;
    let mut length = 0i32;
    // SAFETY: range 来自 TSF；两个 out 参数都是本栈帧有效局部变量。
    unsafe { acp.GetExtent(&mut anchor, &mut length) }?;
    if anchor < 0 || length < 0 {
        return Err(metadata_error());
    }
    let end = anchor.checked_add(length).ok_or_else(metadata_error)?;
    Ok((anchor, end))
}

fn decode_property_variant(value: &mut VARIANT) -> WinResult<Option<u32>> {
    // SAFETY: VARIANT 来自 TSF；活动字段由 vt 判别。读取后再 VariantClear。
    let vt = unsafe { value.Anonymous.Anonymous.vt };
    let decoded = if vt == VT_EMPTY {
        Ok(None)
    } else if vt == VT_I4 {
        // SAFETY: vt 为 VT_I4，lVal 是活动字段；GUID atom 是 32 位无符号值。
        let lval = unsafe { value.Anonymous.Anonymous.Anonymous.lVal };
        Ok(Some(lval as u32))
    } else {
        Err(metadata_error())
    };
    // SAFETY: VARIANT 由 GetValue 填充；windows crate 不实现 Drop。
    let cleared = unsafe { VariantClear(value) };
    cleared?;
    decoded
}

fn resolve_display_attribute(
    category_mgr: &ITfCategoryMgr,
    display_attribute_mgr: &ITfDisplayAttributeMgr,
    atom: u32,
) -> WinResult<TsfDisplayAttribute> {
    // SAFETY: category_mgr 是本线程 TSF 会话持有的有效服务。
    let guid = unsafe { category_mgr.GetGUID(atom) }?;
    if guid == windows::core::GUID::from_u128(0) {
        return Err(metadata_error());
    }
    let mut info: Option<ITfDisplayAttributeInfo> = None;
    // SAFETY: guid 来自本进程 TSF category manager；owner CLSID 可省略。
    unsafe {
        display_attribute_mgr.GetDisplayAttributeInfo(&guid, &mut info, ptr::null_mut())?;
    }
    let info = info.ok_or_else(metadata_error)?;
    // SAFETY: info 是 display_attribute_mgr 刚返回的有效接口。
    if unsafe { info.GetGUID() }? != guid {
        return Err(metadata_error());
    }
    let mut raw = TF_DISPLAYATTRIBUTE::default();
    // SAFETY: raw 是本栈帧可写结构，info 有效。
    unsafe { info.GetAttributeInfo(&mut raw) }?;
    convert_display_attribute(raw)
}

fn convert_display_attribute(raw: TF_DISPLAYATTRIBUTE) -> WinResult<TsfDisplayAttribute> {
    let attribute_kind = raw.bAttr.0;
    if !(TSF_ATTR_OTHER..=TSF_ATTR_FIXEDCONVERTED).contains(&attribute_kind) {
        return Err(metadata_error());
    }
    let line_style = raw.lsStyle.0;
    if !(TSF_LINE_NONE..=TSF_LINE_SQUIGGLE).contains(&line_style) {
        return Err(metadata_error());
    }
    Ok(TsfDisplayAttribute {
        attribute_kind,
        line_style,
        line_bold: raw.fBoldLine.0 != 0,
        text_color: convert_display_color(raw.crText)?,
        background_color: convert_display_color(raw.crBk)?,
        line_color: convert_display_color(raw.crLine)?,
    })
}

fn convert_display_color(color: TF_DA_COLOR) -> WinResult<TsfDisplayColor> {
    let kind = color.r#type.0;
    let (value, resolved_rgb24) = match kind {
        TSF_COLOR_NONE => (0, None),
        TSF_COLOR_SYSCOLOR => {
            // SAFETY: TF_CT_SYSCOLOR 时 nIndex 是活动字段。
            let index = unsafe { color.Anonymous.nIndex };
            if !valid_system_color_index(index) {
                return Err(metadata_error());
            }
            // SAFETY: nIndex 已限制为 Win32 公开系统颜色常量；GetSysColor 是只读查询。
            let colorref = unsafe { GetSysColor(index) };
            (index as u32, Some(colorref_to_rgb24(colorref)))
        }
        TSF_COLOR_COLORREF => {
            // SAFETY: TF_CT_COLORREF 时 cr 是活动字段。
            let colorref = unsafe { color.Anonymous.cr };
            (colorref.0, None)
        }
        _ => return Err(metadata_error()),
    };
    Ok(TsfDisplayColor {
        kind,
        value,
        resolved_rgb24,
    })
}

struct TsfMetadataCollector {
    target_start: i32,
    target_end: i32,
    last_end: i32,
    seen_ranges: usize,
    attributes: Vec<TsfAttributeRange>,
}

impl TsfMetadataCollector {
    fn new(target: (i32, i32)) -> Self {
        Self {
            target_start: target.0,
            target_end: target.1,
            last_end: target.0,
            seen_ranges: 0,
            attributes: Vec::new(),
        }
    }

    fn seen_ranges(&self) -> usize {
        self.seen_ranges
    }

    fn record(
        &mut self,
        extent: (i32, i32),
        attribute: Option<TsfDisplayAttribute>,
    ) -> WinResult<()> {
        let (start, end) = extent;
        if start < self.target_start
            || end > self.target_end
            || start >= end
            || start < self.last_end
            || self.seen_ranges >= MAX_TSF_ATTRIBUTE_RANGES
        {
            return Err(metadata_error());
        }
        self.seen_ranges += 1;
        self.last_end = end;
        if let Some(attribute) = attribute {
            self.attributes.push(TsfAttributeRange {
                start,
                end,
                attribute,
            });
        }
        Ok(())
    }

    fn finish(self) -> TsfCompositionMetadata {
        TsfCompositionMetadata {
            attributes: self.attributes,
            clauses: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::mem::ManuallyDrop;

    use windows::core::BOOL;
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::System::Variant::{VARENUM, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_UI4};
    use windows::Win32::UI::TextServices::{
        TF_ATTR_INPUT, TF_ATTR_OTHER, TF_CT_COLORREF, TF_CT_NONE, TF_CT_SYSCOLOR, TF_DA_COLOR_0,
        TF_LS_NONE, TF_LS_SOLID, TF_LS_SQUIGGLE,
    };

    use super::*;

    fn raw_color_ref(value: u32) -> TF_DA_COLOR {
        TF_DA_COLOR {
            r#type: TF_CT_COLORREF,
            Anonymous: TF_DA_COLOR_0 {
                cr: COLORREF(value),
            },
        }
    }

    fn raw_system_color(index: i32) -> TF_DA_COLOR {
        TF_DA_COLOR {
            r#type: TF_CT_SYSCOLOR,
            Anonymous: TF_DA_COLOR_0 { nIndex: index },
        }
    }

    fn raw_none_color() -> TF_DA_COLOR {
        TF_DA_COLOR {
            r#type: TF_CT_NONE,
            Anonymous: TF_DA_COLOR_0 { nIndex: 0 },
        }
    }

    fn raw_display_attribute(
        attribute_kind: windows::Win32::UI::TextServices::TF_DA_ATTR_INFO,
        line_style: windows::Win32::UI::TextServices::TF_DA_LINESTYLE,
        text_color: TF_DA_COLOR,
        background_color: TF_DA_COLOR,
    ) -> TF_DISPLAYATTRIBUTE {
        TF_DISPLAYATTRIBUTE {
            crText: text_color,
            crBk: background_color,
            lsStyle: line_style,
            fBoldLine: BOOL(0),
            crLine: raw_none_color(),
            bAttr: attribute_kind,
        }
    }

    fn synthetic_display_attribute() -> TsfDisplayAttribute {
        TsfDisplayAttribute {
            attribute_kind: TF_ATTR_INPUT.0,
            line_style: TF_LS_SOLID.0,
            line_bold: true,
            text_color: TsfDisplayColor {
                kind: TSF_COLOR_COLORREF,
                value: 0x0012_3456,
                resolved_rgb24: None,
            },
            background_color: TsfDisplayColor {
                kind: TSF_COLOR_SYSCOLOR,
                value: 7,
                resolved_rgb24: None,
            },
            line_color: TsfDisplayColor::default(),
        }
    }

    fn variant_with(vt: VARENUM, lval: i32) -> VARIANT {
        VARIANT {
            Anonymous: VARIANT_0 {
                Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                    vt,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: VARIANT_0_0_0 { lVal: lval },
                }),
            },
        }
    }

    #[test]
    fn display_attribute_conversion_preserves_defined_fields_and_rejects_unknown_values() {
        let mut raw = raw_display_attribute(
            TF_ATTR_INPUT,
            TF_LS_SQUIGGLE,
            raw_color_ref(0x0000_00FF),
            raw_system_color(7),
        );
        raw.fBoldLine = BOOL(1);
        raw.crLine = raw_color_ref(0x0011_2233);
        let converted = convert_display_attribute(raw).expect("valid display attribute");
        assert_eq!(converted.attribute_kind, TF_ATTR_INPUT.0);
        assert_eq!(converted.line_style, TSF_LINE_SQUIGGLE);
        assert!(converted.line_bold);
        assert_eq!(
            converted.text_color,
            TsfDisplayColor {
                kind: TSF_COLOR_COLORREF,
                value: 0x0000_00FF,
                resolved_rgb24: None,
            }
        );
        let expected_system_rgb = colorref_to_rgb24(unsafe { GetSysColor(7) });
        assert_eq!(converted.background_color.kind, TSF_COLOR_SYSCOLOR);
        assert_eq!(converted.background_color.value, 7);
        assert_eq!(
            converted.background_color.resolved_rgb24,
            Some(expected_system_rgb)
        );
        assert_eq!(
            converted.line_color,
            TsfDisplayColor {
                kind: TSF_COLOR_COLORREF,
                value: 0x0011_2233,
                resolved_rgb24: None,
            }
        );

        let unknown_kind = raw_display_attribute(
            windows::Win32::UI::TextServices::TF_DA_ATTR_INFO(99),
            TF_LS_NONE,
            raw_none_color(),
            raw_none_color(),
        );
        assert!(convert_display_attribute(unknown_kind).is_err());

        let unknown_line = raw_display_attribute(
            TF_ATTR_OTHER,
            windows::Win32::UI::TextServices::TF_DA_LINESTYLE(99),
            raw_none_color(),
            raw_none_color(),
        );
        assert!(convert_display_attribute(unknown_line).is_err());

        let mut bad_color = raw_display_attribute(
            TF_ATTR_INPUT,
            TF_LS_NONE,
            raw_none_color(),
            raw_none_color(),
        );
        bad_color.crText.r#type = windows::Win32::UI::TextServices::TF_DA_COLORTYPE(99);
        assert!(convert_display_attribute(bad_color).is_err());

        let mut invalid_system = raw_display_attribute(
            TF_ATTR_INPUT,
            TF_LS_NONE,
            raw_system_color(-1),
            raw_none_color(),
        );
        assert!(convert_display_attribute(invalid_system).is_err());
        invalid_system.crText = raw_system_color(25);
        assert!(convert_display_attribute(invalid_system).is_err());
        invalid_system.crText = raw_system_color(31);
        assert!(convert_display_attribute(invalid_system).is_err());
    }

    #[test]
    fn property_variant_decoder_accepts_only_empty_and_i4_and_always_clears() {
        let mut empty = VARIANT::default();
        assert_eq!(decode_property_variant(&mut empty).unwrap(), None);
        assert_eq!(unsafe { empty.Anonymous.Anonymous.vt }, VT_EMPTY);

        let mut atom = variant_with(VT_I4, -1);
        assert_eq!(decode_property_variant(&mut atom).unwrap(), Some(u32::MAX));
        assert_eq!(unsafe { atom.Anonymous.Anonymous.vt }, VT_EMPTY);

        let mut wrong = variant_with(VT_UI4, 7);
        assert!(decode_property_variant(&mut wrong).is_err());
        assert_eq!(unsafe { wrong.Anonymous.Anonymous.vt }, VT_EMPTY);
    }

    #[test]
    fn collector_rejects_out_of_bounds_overlap_and_overflow_counts() {
        let mut collector = TsfMetadataCollector::new((5, 10));
        collector
            .record((5, 7), Some(synthetic_display_attribute()))
            .unwrap();
        collector.record((7, 10), None).unwrap();
        let metadata = collector.finish();
        assert_eq!(metadata.attributes.len(), 1);
        assert_eq!(
            (metadata.attributes[0].start, metadata.attributes[0].end),
            (5, 7)
        );
        assert!(metadata.clauses.is_empty());

        let mut collector = TsfMetadataCollector::new((5, 10));
        assert!(collector
            .record((4, 6), Some(synthetic_display_attribute()))
            .is_err());
        assert!(collector.record((6, 11), None).is_err());
        assert!(collector.record((7, 7), None).is_err());
        assert!(collector.record((8, 7), None).is_err());

        let mut collector = TsfMetadataCollector::new((0, 10));
        collector.record((2, 6), None).unwrap();
        assert!(collector.record((5, 8), None).is_err());

        let mut collector = TsfMetadataCollector::new((0, 1_000));
        for index in 0..MAX_TSF_ATTRIBUTE_RANGES {
            let start = index as i32;
            collector.record((start, start + 1), None).unwrap();
        }
        assert!(collector.record((128, 129), None).is_err());
    }
}
