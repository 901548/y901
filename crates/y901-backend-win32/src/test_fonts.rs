//! Deterministic, test-only font fixtures shared with `y901-render`.

#![allow(dead_code)]

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;

use windows::core::{Interface, PCWSTR};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteFactory5, IDWriteFontCollection1, IDWriteFontFile,
    DWRITE_FACTORY_TYPE_SHARED,
};

use crate::backend::font::TextEngine;

pub(crate) const LATIN: &[u8] = include_bytes!("../../y901-render/testdata/fonts/DejaVuSans.ttf");
pub(crate) const LATIN_MONO: &[u8] =
    include_bytes!("../../y901-render/testdata/fonts/DejaVuSansMono.ttf");
pub(crate) const CJK: &[u8] =
    include_bytes!("../../y901-render/testdata/fonts/NotoSansSC-test.ttf");
pub(crate) const EMOJI: &[u8] =
    include_bytes!("../../y901-render/testdata/fonts/NotoEmoji-test.ttf");
pub(crate) const LOCALE: &[u8] =
    include_bytes!("../../y901-render/testdata/fonts/Y901Locale-test.ttf");
pub(crate) const VARIABLE: &[u8] =
    include_bytes!("../../y901-render/testdata/fonts/NotoSansVar-test.ttf");

pub(crate) fn latin() -> Vec<u8> {
    LATIN.to_vec()
}

pub(crate) fn latin_mono() -> Vec<u8> {
    LATIN_MONO.to_vec()
}

pub(crate) fn cjk() -> Vec<u8> {
    CJK.to_vec()
}

pub(crate) fn emoji() -> Vec<u8> {
    EMOJI.to_vec()
}

pub(crate) fn locale() -> Vec<u8> {
    LOCALE.to_vec()
}

pub(crate) fn variable() -> Vec<u8> {
    VARIABLE.to_vec()
}

/// 把 fixture 的 `wdth` 轴改写为 `ital` / `slnt`，并重写轴范围与命名实例坐标。
///
/// 只用于验证 catalog 默认样式投影不采用 DirectWrite 对命名实例报告的样式；
/// 不改变任何落盘 fixture 或生产字体。
pub(crate) fn variable_with_style_axis(
    tag: [u8; 4],
    min: f32,
    default_value: f32,
    max: f32,
    named_instance_value: f32,
) -> Vec<u8> {
    fn fixed_16_16(raw: i32) -> [u8; 4] {
        raw.to_be_bytes()
    }
    let mut data = variable();
    let table_count = usize::from(u16::from_be_bytes([data[4], data[5]]));
    let fvar_offset = (0..table_count)
        .map(|index| 12 + index * 16)
        .find(|&record| &data[record..record + 4] == b"fvar")
        .map(|record| {
            usize::try_from(u32::from_be_bytes([
                data[record + 8],
                data[record + 9],
                data[record + 10],
                data[record + 11],
            ]))
            .expect("fvar offset fits usize")
        })
        .expect("fixture fvar table");
    let u16_at = |offset: usize| u16::from_be_bytes([data[offset], data[offset + 1]]);
    let axis_offset = usize::from(u16_at(fvar_offset + 4));
    let axis_count = usize::from(u16_at(fvar_offset + 8));
    let axis_size = usize::from(u16_at(fvar_offset + 10));
    let instance_count = usize::from(u16_at(fvar_offset + 12));
    let instance_size = usize::from(u16_at(fvar_offset + 14));
    assert_eq!(axis_count, 2, "fixture must expose wght + wdth");
    let axis_record = fvar_offset + axis_offset + axis_size;
    data[axis_record..axis_record + 4].copy_from_slice(&tag);
    data[axis_record + 4..axis_record + 8].copy_from_slice(&fixed_16_16((min * 65536.0) as i32));
    data[axis_record + 8..axis_record + 12]
        .copy_from_slice(&fixed_16_16((default_value * 65536.0) as i32));
    data[axis_record + 12..axis_record + 16].copy_from_slice(&fixed_16_16((max * 65536.0) as i32));
    let instances_start = fvar_offset + axis_offset + axis_count * axis_size;
    for index in 0..instance_count {
        let coordinate = instances_start + index * instance_size + 4 + 4;
        let value = if index == 0 {
            named_instance_value
        } else {
            default_value
        };
        data[coordinate..coordinate + 4].copy_from_slice(&fixed_16_16((value * 65536.0) as i32));
    }
    data
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FixtureFace {
    Latin,
    LatinMono,
    Collection,
    Cjk,
    Emoji,
    Variable,
}

impl FixtureFace {
    pub(crate) const fn file_name(self) -> &'static str {
        match self {
            Self::Latin => "DejaVuSans.ttf",
            Self::LatinMono => "DejaVuSansMono.ttf",
            Self::Collection => "DejaVu-test.ttc",
            Self::Cjk => "NotoSansSC-test.ttf",
            Self::Emoji => "NotoEmoji-test.ttf",
            Self::Variable => "NotoSansVar-test.ttf",
        }
    }

    pub(crate) const fn family_name(self) -> &'static str {
        match self {
            Self::Latin => "DejaVu Sans",
            Self::LatinMono => "DejaVu Sans Mono",
            Self::Collection => "DejaVu Sans",
            Self::Cjk => "Noto Sans SC",
            Self::Emoji => "Noto Emoji",
            Self::Variable => "Noto Sans",
        }
    }

    fn path(self) -> Result<PathBuf, String> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("y901-render")
            .join("testdata")
            .join("fonts")
            .join(self.file_name());
        path.canonicalize().map_err(|err| {
            format!(
                "fixture font {} is unavailable from CARGO_MANIFEST_DIR: {err}",
                path.display()
            )
        })
    }
}

pub(crate) struct FixtureCollection {
    factory: IDWriteFactory5,
    pub(crate) collection: IDWriteFontCollection1,
}

impl FixtureCollection {
    /// 交出 fixture 的 COM 所有权，供 font locator 测试构造其拥有型包装。
    pub(crate) fn into_parts(self) -> (IDWriteFactory5, IDWriteFontCollection1) {
        (self.factory, self.collection)
    }
}

pub(crate) fn fixture_collection(faces: &[FixtureFace]) -> Result<FixtureCollection, String> {
    if faces.is_empty() {
        return Err("fixture font collection cannot be empty".to_string());
    }

    let factory: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }
        .map_err(|err| format!("DWriteCreateFactory failed: {err}"))?;
    let factory: IDWriteFactory5 = factory.cast().map_err(|err| {
        format!(
            "IDWriteFactory5 is unavailable (Windows 10 file-backed custom font sets required): {err}"
        )
    })?;

    let builder = unsafe { factory.CreateFontSetBuilder() }
        .map_err(|err| format!("CreateFontSetBuilder failed: {err}"))?;

    let mut files = Vec::with_capacity(faces.len());
    for &face in faces {
        let path = face.path()?;
        let path_wide = wide_os_str(path.as_os_str());
        let file: IDWriteFontFile =
            unsafe { factory.CreateFontFileReference(PCWSTR(path_wide.as_ptr()), None) }.map_err(
                |err| {
                    format!(
                        "CreateFontFileReference failed for {}: {err}",
                        path.display()
                    )
                },
            )?;
        unsafe { builder.AddFontFile(&file) }
            .map_err(|err| format!("AddFontFile failed for {}: {err}", path.display()))?;
        files.push(file);
    }

    let font_set =
        unsafe { builder.CreateFontSet() }.map_err(|err| format!("CreateFontSet failed: {err}"))?;
    let collection = unsafe { factory.CreateFontCollectionFromFontSet(&font_set) }
        .map_err(|err| format!("CreateFontCollectionFromFontSet failed: {err}"))?;

    drop(files);
    drop(builder);
    drop(font_set);

    Ok(FixtureCollection {
        factory,
        collection,
    })
}

pub(crate) fn fixture_engine(face: FixtureFace, font_size: f32) -> Result<TextEngine, String> {
    let FixtureCollection {
        factory,
        collection,
    } = fixture_collection(&[face])?;
    let (cell_width, cell_height) = y901_render::cell_metrics_for(font_size);
    TextEngine::new_with_collection(
        factory,
        collection,
        face.family_name(),
        font_size,
        cell_width,
        cell_height,
    )
}

fn wide_os_str(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::BOOL;

    fn family_names(collection: &IDWriteFontCollection1) -> Vec<String> {
        let family = unsafe { collection.GetFontFamily(0) }.expect("fixture font family");
        let names = unsafe { family.GetFamilyNames() }.expect("fixture family names");
        let count = unsafe { names.GetCount() };
        assert!(count > 0, "fixture family must expose at least one name");
        let mut out = Vec::new();
        for index in 0..count {
            let len = unsafe { names.GetStringLength(index) }.expect("family name length") as usize;
            let mut buffer = vec![0u16; len + 1];
            unsafe { names.GetString(index, &mut buffer) }.expect("family name string");
            let end = buffer
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(buffer.len());
            out.push(String::from_utf16_lossy(&buffer[..end]));
        }
        out
    }

    #[test]
    fn fixture_collections_contain_only_requested_family() {
        for face in [
            FixtureFace::Latin,
            FixtureFace::LatinMono,
            FixtureFace::Cjk,
            FixtureFace::Emoji,
            FixtureFace::Variable,
        ] {
            let fixture = fixture_collection(&[face]).expect("fixture collection");
            let family_count = unsafe { fixture.collection.GetFontFamilyCount() };
            assert_eq!(
                family_count, 1,
                "{face:?} fixture collection must contain exactly one font family"
            );
            let names = family_names(&fixture.collection);
            assert!(
                names.iter().any(|name| name == face.family_name()),
                "{face:?} fixture collection names {names:?} must include {:?}",
                face.family_name()
            );

            for system_family in ["Segoe UI", "NSimSun", "Arial"] {
                let wide = wide_os_str(OsStr::new(system_family));
                let mut index = 0u32;
                let mut exists = BOOL(0);
                unsafe {
                    fixture.collection.FindFamilyName(
                        PCWSTR(wide.as_ptr()),
                        &mut index,
                        &mut exists,
                    )
                }
                .expect("FindFamilyName");
                assert!(
                    !exists.as_bool(),
                    "{face:?} fixture collection must not expose system family {system_family}"
                );
            }
        }
    }
}
