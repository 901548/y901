//! Windows 字体发现与定位（P2.2，私有基础设施）。
//!
//! DirectWrite 在这里只负责发现系统字体、读取文件字节与 collection face index。
//! 生成出来的 [`FontCatalog`] 仍由纯 Rust 的 `ttf-parser` 验证，并交给
//! [`FontContext`] 原子发布。生产路径只把请求字族与 `FontPolicy` 回退字族装入
//! 目录，避免一次把整台机器的全部字体字节常驻内存。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use y901_render::backend_font::{
    FaceSlot, FontCatalog, FontCatalogError, FontContext, FontContextError, FontContextIdentity,
    FontContextRevision, FontResourceId, FontResourceSnapshot, FontSource, FontStretch,
    VariationKey,
};
use y901_ui::{FontFamily, FontStyle, FontWeight};

use super::{Factory, Font, FontCollection, FontFile, LocalizedStrings};

/// DirectWrite 字体发现/定位错误。
#[derive(Debug)]
pub(crate) enum FontLocatorError {
    /// DirectWrite COM 调用失败。
    Com(String),
    /// DirectWrite 返回的轴值无法映射到框架的公开轴类型。
    InvalidMetadata(String),
    /// 整个字体集合没有产生任何可验证 face。
    NoUsableFaces,
    /// renderer 上下文或资源身份拒绝发布 catalog。
    Context(FontContextError),
    /// catalog builder 拒绝某个已验证 face。
    Catalog(FontCatalogError),
}

impl fmt::Display for FontLocatorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Com(message) => write!(f, "DirectWrite font discovery failed: {message}"),
            Self::InvalidMetadata(message) => {
                write!(f, "DirectWrite font metadata is invalid: {message}")
            }
            Self::NoUsableFaces => f.write_str("font collection contains no usable faces"),
            Self::Context(error) => {
                write!(f, "font context rejected the discovered catalog: {error}")
            }
            Self::Catalog(error) => {
                write!(f, "font catalog rejected a discovered face: {error}")
            }
        }
    }
}

impl std::error::Error for FontLocatorError {}

impl From<FontContextError> for FontLocatorError {
    fn from(value: FontContextError) -> Self {
        Self::Context(value)
    }
}

impl From<FontCatalogError> for FontLocatorError {
    fn from(value: FontCatalogError) -> Self {
        Self::Catalog(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ResourceKey(Vec<u8>);

struct CachedResource {
    size: u64,
    last_write_time: Option<u64>,
    snapshot: Arc<FontResourceSnapshot>,
}

/// 使用 DirectWrite 枚举系统字体并构建/刷新 `FontContext` catalog。
///
/// 定位器只保存不可变字体资源快照与 DirectWrite 对象；每次刷新先完整构建并
/// 验证新 catalog，成功后才通过 [`FontContext::replace_catalog`] 原子发布。
/// 生产刷新在独立暂存缓存中重新读取每个命中的字体文件；即使 size 与
/// last-write-time 未变化，也不会据此复用旧字节。新字节与旧快照完全一致时继续
/// 复用同一个 [`FontResourceSnapshot`]，只有内容变化才分配新的
/// `FontResourceId`。
pub(crate) struct DirectWriteFontLocator {
    factory: Factory,
    collection: FontCollection,
    resources: HashMap<ResourceKey, CachedResource>,
}

impl DirectWriteFontLocator {
    /// 创建 DirectWrite 定位器并取得系统字体集合。
    pub(crate) fn new() -> Result<Self, FontLocatorError> {
        let factory = unsafe { Factory::create_shared() }.map_err(FontLocatorError::Com)?;
        let collection =
            unsafe { factory.system_font_collection() }.map_err(FontLocatorError::Com)?;
        Ok(Self {
            factory,
            collection,
            resources: HashMap::new(),
        })
    }

    /// 只加载指定字族并原子发布 catalog（ASCII 大小写不敏感匹配）。
    ///
    /// 发现层仍枚举完整系统字体集合以取得最新元数据，但只有命中所选字族的
    /// 真实 face 才会读取文件字节并进入目录。空结果或失败时旧 catalog、
    /// revision 与资源缓存均保持不变。
    pub(crate) fn refresh_selected(
        &mut self,
        families: &[FontFamily],
        context: &FontContext,
    ) -> Result<FontContextRevision, FontLocatorError> {
        self.refresh_filtered(Some(families), context)
    }

    fn refresh_filtered(
        &mut self,
        families: Option<&[FontFamily]>,
        context: &FontContext,
    ) -> Result<FontContextRevision, FontLocatorError> {
        let collection = unsafe { self.factory.system_font_collection_with_updates(true) }
            .map_err(FontLocatorError::Com)?;
        self.refresh_collection(collection, families, context)
    }

    fn refresh_collection(
        &mut self,
        collection: FontCollection,
        families: Option<&[FontFamily]>,
        context: &FontContext,
    ) -> Result<FontContextRevision, FontLocatorError> {
        let mut refreshed_resources = HashMap::new();
        let catalog = Self::build_catalog_filtered(
            &mut refreshed_resources,
            Some(&self.resources),
            &collection,
            context.identity(),
            families,
        )?;
        let revision = Self::publish_catalog_into(catalog, context, &mut refreshed_resources)?;
        self.resources = refreshed_resources;
        self.collection = collection;
        Ok(revision)
    }

    /// 从当前已持有的字体集合重新构建并发布 catalog。
    #[cfg(test)]
    pub(crate) fn rebuild(
        &mut self,
        context: &FontContext,
    ) -> Result<FontContextRevision, FontLocatorError> {
        let catalog =
            Self::build_catalog_from(&mut self.resources, &self.collection, context.identity())?;
        self.publish_catalog(catalog, context)
    }

    /// 只构建 catalog，不发布到上下文。
    #[cfg(test)]
    pub(crate) fn build_catalog(
        &mut self,
        context: FontContextIdentity,
    ) -> Result<FontCatalog, FontLocatorError> {
        Self::build_catalog_from(&mut self.resources, &self.collection, context)
    }

    #[cfg(test)]
    fn publish_catalog(
        &mut self,
        catalog: FontCatalog,
        context: &FontContext,
    ) -> Result<FontContextRevision, FontLocatorError> {
        Self::publish_catalog_into(catalog, context, &mut self.resources)
    }

    fn publish_catalog_into(
        catalog: FontCatalog,
        context: &FontContext,
        resources: &mut HashMap<ResourceKey, CachedResource>,
    ) -> Result<FontContextRevision, FontLocatorError> {
        if catalog.is_empty() {
            return Err(FontLocatorError::NoUsableFaces);
        }
        let used_resources: HashSet<FontResourceId> =
            catalog.faces().map(|slot| slot.id().resource()).collect();
        let revision = context
            .replace_catalog(catalog)
            .map_err(FontLocatorError::Context)?;
        resources.retain(|_, cached| used_resources.contains(&cached.snapshot.id()));
        Ok(revision)
    }

    #[cfg(test)]
    fn build_catalog_from(
        resources: &mut HashMap<ResourceKey, CachedResource>,
        collection: &FontCollection,
        context: FontContextIdentity,
    ) -> Result<FontCatalog, FontLocatorError> {
        Self::build_catalog_filtered(resources, None, collection, context, None)
    }

    fn build_catalog_filtered(
        resources: &mut HashMap<ResourceKey, CachedResource>,
        previous_resources: Option<&HashMap<ResourceKey, CachedResource>>,
        collection: &FontCollection,
        context: FontContextIdentity,
        selected_families: Option<&[FontFamily]>,
    ) -> Result<FontCatalog, FontLocatorError> {
        type FaceExpansionMap =
            HashMap<(FontResourceId, u32), Arc<[(FontWeight, FontStyle, Arc<FaceSlot>)]>>;

        let mut builder = FontCatalog::builder(context);
        let mut seen = HashSet::new();
        let mut expansions: FaceExpansionMap = HashMap::new();
        let family_count = unsafe { collection.family_count() };

        for family_index in 0..family_count {
            let family = match unsafe { collection.family(family_index) } {
                Ok(family) => family,
                Err(_) => continue,
            };
            let family_name = match unsafe { family.family_names() } {
                Ok(names) => match unsafe { preferred_string(&names) } {
                    Some(name) => name,
                    None => continue,
                },
                Err(_) => continue,
            };
            let ui_family = FontFamily::new(family_name);
            if let Some(selected) = selected_families {
                if !selected
                    .iter()
                    .any(|family| family_matches(family.as_str(), ui_family.as_str()))
                {
                    continue;
                }
            }
            let font_count = unsafe { family.font_count() };

            for font_index in 0..font_count {
                let font = match unsafe { family.font(font_index) } {
                    Ok(font) => font,
                    Err(_) => continue,
                };
                if unsafe { font.simulations() } != 0 {
                    continue;
                }
                let weight = match ui_weight(unsafe { font.weight() }) {
                    Ok(weight) => weight,
                    Err(_) => continue,
                };
                let style = match ui_style(unsafe { font.style() }) {
                    Ok(style) => style,
                    Err(_) => continue,
                };
                // DirectWrite 是发现层；catalog 的规范 stretch 来自 FaceSlot
                // 中由 ttf-parser 解析的字体数据。这里仍校验 DirectWrite 轴值，
                // 避免把越界或未定义的枚举静默当作合法宽度。
                let _directwrite_stretch = match ui_stretch(unsafe { font.stretch() }) {
                    Ok(stretch) => stretch,
                    Err(_) => continue,
                };
                let slot = match face_slot_for_font(resources, previous_resources, &font, context) {
                    Ok(Some(slot)) => slot,
                    Ok(None) => continue,
                    Err(FontLocatorError::Context(error)) => {
                        return Err(FontLocatorError::Context(error));
                    }
                    Err(_) => continue,
                };

                let key = (slot.id().resource(), slot.face_index());
                let candidates = if let Some(cached) = expansions.get(&key) {
                    Arc::clone(cached)
                } else {
                    // DirectWrite 会把可变字体的命名实例当作独立 IDWriteFont
                    // 返回，且这些对象共享同一文件与 face index。先按物理 face
                    // 展开一次；默认槽的字重取自 fvar 默认轴，而不是平台对
                    // 某个命名实例报告的 weight。
                    let base_weight = slot.default_variation_weight().unwrap_or(weight);
                    let base_style = catalog_face_style(&slot, style);
                    let mut entries: Vec<(FontWeight, FontStyle, Arc<FaceSlot>)> =
                        vec![(base_weight, base_style, Arc::clone(&slot))];
                    // 命名实例元数据损坏时只保留已经验证的默认 face；不让单个
                    // 系统字体的可选实例表错误污染整个目录，也不提交任何载荷实例。
                    let named_slots = slot.named_instance_slots().unwrap_or_default();
                    for instance in named_slots {
                        let instance_weight = match instance.variation_weight() {
                            Some(weight) => weight,
                            None if instance
                                .id()
                                .variation()
                                .iter()
                                .any(|(tag, _)| tag == *b"wght") =>
                            {
                                continue;
                            }
                            None => base_weight,
                        };
                        let instance_style = catalog_face_style(&instance, base_style);
                        entries.push((instance_weight, instance_style, Arc::new(instance)));
                    }
                    let candidates: Arc<[(FontWeight, FontStyle, Arc<FaceSlot>)]> = entries.into();
                    expansions.insert(key, Arc::clone(&candidates));
                    candidates
                };
                for (slot_weight, slot_style, slot) in candidates.iter() {
                    if !seen.insert((
                        ui_family.clone(),
                        *slot_weight,
                        *slot_style,
                        slot.id().clone(),
                    )) {
                        continue;
                    }
                    builder.add_face_with_metadata(
                        ui_family.clone(),
                        *slot_weight,
                        *slot_style,
                        FontSource::System,
                        Arc::clone(slot),
                    )?;
                }
            }
        }

        Ok(builder.build())
    }

    fn resource_for_file(
        resources: &mut HashMap<ResourceKey, CachedResource>,
        previous_resources: Option<&HashMap<ResourceKey, CachedResource>>,
        file: &FontFile,
    ) -> Result<Option<Arc<FontResourceSnapshot>>, FontLocatorError> {
        let key = ResourceKey(unsafe { file.reference_key() }.map_err(FontLocatorError::Com)?);
        let loader = unsafe { file.loader() }.map_err(FontLocatorError::Com)?;
        let stream =
            unsafe { loader.create_stream_from_key(&key.0) }.map_err(FontLocatorError::Com)?;
        let size = unsafe { stream.size() }.map_err(FontLocatorError::Com)?;
        let last_write_time = unsafe { stream.last_write_time() };

        if let Some(cached) = resources.get(&key) {
            if cached.size == size && cached.last_write_time == last_write_time {
                return Ok(Some(Arc::clone(&cached.snapshot)));
            }
        }

        let bytes = unsafe { stream.read_all() }.map_err(FontLocatorError::Com)?;
        let snapshot = if let Some(previous) = previous_resources.and_then(|map| map.get(&key)) {
            if previous.snapshot.data().as_ref() == bytes.as_slice() {
                Arc::clone(&previous.snapshot)
            } else {
                Arc::new(
                    FontResourceSnapshot::from_bytes(bytes).map_err(FontLocatorError::Context)?,
                )
            }
        } else {
            Arc::new(FontResourceSnapshot::from_bytes(bytes).map_err(FontLocatorError::Context)?)
        };
        resources.insert(
            key,
            CachedResource {
                size,
                last_write_time,
                snapshot: Arc::clone(&snapshot),
            },
        );
        Ok(Some(snapshot))
    }

    #[cfg(test)]
    fn from_collection(
        factory: windows::Win32::Graphics::DirectWrite::IDWriteFactory5,
        collection: windows::Win32::Graphics::DirectWrite::IDWriteFontCollection1,
    ) -> Self {
        use windows::core::Interface as _;

        let factory = unsafe { Factory::from_raw(factory.into_raw()) }
            .expect("fixture factory pointer must be non-null");
        let collection = unsafe { FontCollection::from_raw(collection.into_raw()) }
            .expect("fixture collection pointer must be non-null");
        Self {
            factory,
            collection,
            resources: HashMap::new(),
        }
    }

    #[cfg(test)]
    fn install_collection_for_test(
        &mut self,
        collection: FontCollection,
        context: &FontContext,
    ) -> Result<FontContextRevision, FontLocatorError> {
        let catalog =
            Self::build_catalog_from(&mut self.resources, &collection, context.identity())?;
        let revision = self.publish_catalog(catalog, context)?;
        self.collection = collection;
        Ok(revision)
    }
}

fn family_matches(candidate: &str, requested: &str) -> bool {
    candidate == requested || candidate.eq_ignore_ascii_case(requested)
}

thread_local! {
    static SYSTEM_LOCATOR: RefCell<Option<DirectWriteFontLocator>> = const { RefCell::new(None) };
}

/// 在生产 UI 线程上复用 DirectWrite 定位器与已验证资源快照。
///
/// locator 的 COM 包装不跨线程发送；同线程的窗口、弹层与 DPI 重建共享这份
/// 缓存，避免重复读盘。每次刷新仍会查询 DirectWrite 的最新字体集合。
pub(crate) fn refresh_production_catalog(
    context: &FontContext,
    families: &[FontFamily],
) -> Result<FontContextRevision, FontLocatorError> {
    SYSTEM_LOCATOR.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = Some(DirectWriteFontLocator::new()?);
        }
        slot.as_mut()
            .expect("system locator initialized above")
            .refresh_selected(families, context)
    })
}

fn face_slot_for_font(
    resources: &mut HashMap<ResourceKey, CachedResource>,
    previous_resources: Option<&HashMap<ResourceKey, CachedResource>>,
    font: &Font,
    context: FontContextIdentity,
) -> Result<Option<Arc<FaceSlot>>, FontLocatorError> {
    let face = match unsafe { font.create_face() } {
        Ok(face) => face,
        Err(_) => return Ok(None),
    };
    let face_index = unsafe { face.index() };
    let files = match unsafe { face.files() } {
        Ok(files) => files,
        Err(_) => return Ok(None),
    };

    for file in &files {
        match DirectWriteFontLocator::resource_for_file(resources, previous_resources, file) {
            Ok(Some(snapshot)) => {
                match FaceSlot::from_resource(context, snapshot, face_index, VariationKey::empty())
                {
                    Ok(slot) => return Ok(Some(Arc::new(slot))),
                    Err(_) => continue,
                }
            }
            Ok(None) => continue,
            Err(FontLocatorError::Context(error)) => {
                return Err(FontLocatorError::Context(error));
            }
            Err(_) => continue,
        }
    }
    Ok(None)
}

fn catalog_face_style(slot: &FaceSlot, platform_style: FontStyle) -> FontStyle {
    slot.variation_style()
        .or_else(|| slot.default_variation_style())
        .unwrap_or(platform_style)
}

unsafe fn preferred_string(names: &LocalizedStrings) -> Option<String> {
    let count = names.count();
    if count == 0 {
        return None;
    }

    let locale = super::wide("en-us");
    if let Ok(Some(index)) = names.find_locale_name(&locale) {
        if index < count {
            if let Ok(value) = names.string(index) {
                if !value.is_empty() {
                    return Some(value);
                }
            }
        }
    }

    for index in 0..count {
        if let Ok(value) = names.string(index) {
            if !value.is_empty() {
                return Some(value);
            }
        }
    }
    None
}

fn ui_weight(value: i32) -> Result<FontWeight, FontLocatorError> {
    let value = u16::try_from(value).map_err(|_| {
        FontLocatorError::InvalidMetadata(format!("font weight {value} is out of range"))
    })?;
    FontWeight::new(value).ok_or_else(|| {
        FontLocatorError::InvalidMetadata(format!(
            "font weight {value} is outside the supported 1..=1000 range"
        ))
    })
}

fn ui_style(value: i32) -> Result<FontStyle, FontLocatorError> {
    match value {
        0 => Ok(FontStyle::Normal),
        1 => Ok(FontStyle::Oblique),
        2 => Ok(FontStyle::Italic),
        _ => Err(FontLocatorError::InvalidMetadata(format!(
            "font style value {value} is not a DWRITE_FONT_STYLE discriminant"
        ))),
    }
}

fn ui_stretch(value: i32) -> Result<FontStretch, FontLocatorError> {
    let value = u16::try_from(value).map_err(|_| {
        FontLocatorError::InvalidMetadata(format!("font stretch {value} is out of range"))
    })?;
    FontStretch::new(value).ok_or_else(|| {
        FontLocatorError::InvalidMetadata(format!(
            "font stretch {value} is outside the OpenType 1..=9 range"
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::super::{Factory, FontCollection, FontFile};
    use super::*;
    use crate::test_fonts::{fixture_collection, FixtureFace};
    use windows::Win32::Graphics::DirectWrite::IDWriteFontCollection1;
    use y901_render::backend_font::{FontResolver, FontResourceSnapshot};
    use y901_render::MyFontEngine;
    use y901_ui::{FontFallback, FontPolicy};

    fn locator_from_fixture(faces: &[FixtureFace]) -> DirectWriteFontLocator {
        let fixture = fixture_collection(faces).expect("fixture collection");
        let (factory, collection) = fixture.into_parts();
        DirectWriteFontLocator::from_collection(factory, collection)
    }

    fn wrap_collection(collection: IDWriteFontCollection1) -> FontCollection {
        use windows::core::Interface as _;
        unsafe { FontCollection::from_raw(collection.into_raw()) }
            .expect("fixture collection pointer must be non-null")
    }

    fn fixture_font_file(locator: &DirectWriteFontLocator) -> FontFile {
        let family = unsafe { locator.collection.family(0) }.expect("family");
        let font = unsafe { family.font(0) }.expect("font");
        let face = unsafe { font.create_face() }.expect("face");
        assert_eq!(unsafe { face.index() }, 0, "TTF fixture must be face 0");
        let files = unsafe { face.files() }.expect("files");
        assert_eq!(files.len(), 1, "fixture font must have one file");
        files.into_iter().next().expect("font file")
    }

    #[test]
    fn directwrite_metadata_is_validated_not_clamped() {
        assert_eq!(ui_weight(1).expect("min weight").get(), 1);
        assert_eq!(ui_weight(1000).expect("max weight").get(), 1000);
        assert!(matches!(
            ui_weight(0),
            Err(FontLocatorError::InvalidMetadata(_))
        ));
        assert!(matches!(
            ui_weight(1001),
            Err(FontLocatorError::InvalidMetadata(_))
        ));
        assert!(matches!(
            ui_weight(-1),
            Err(FontLocatorError::InvalidMetadata(_))
        ));

        assert_eq!(ui_style(0).expect("normal"), FontStyle::Normal);
        assert_eq!(ui_style(1).expect("oblique"), FontStyle::Oblique);
        assert_eq!(ui_style(2).expect("italic"), FontStyle::Italic);
        assert!(matches!(
            ui_style(3),
            Err(FontLocatorError::InvalidMetadata(_))
        ));

        assert_eq!(ui_stretch(1).expect("min stretch").get(), 1);
        assert_eq!(ui_stretch(9).expect("max stretch").get(), 9);
        assert!(matches!(
            ui_stretch(0),
            Err(FontLocatorError::InvalidMetadata(_))
        ));
        assert!(matches!(
            ui_stretch(10),
            Err(FontLocatorError::InvalidMetadata(_))
        ));
    }

    #[test]
    fn catalog_style_projects_fvar_defaults_instead_of_directwrite_named_instance_style() {
        let context = FontContext::new().expect("context").identity();
        let slnt = crate::test_fonts::variable_with_style_axis(*b"slnt", -12.0, 0.0, 0.0, -12.0);
        let default_slot = FaceSlot::from_bytes(context, slnt.clone(), 0, VariationKey::empty())
            .expect("default slnt face");
        assert_eq!(
            catalog_face_style(&default_slot, FontStyle::Italic),
            FontStyle::Normal,
            "DirectWrite's per-named-instance style must not override the fvar default"
        );
        let named_slot =
            FaceSlot::from_bytes(context, slnt, 0, VariationKey::new([(*b"slnt", -12.0)]))
                .expect("oblique named face");
        assert_eq!(
            catalog_face_style(&named_slot, FontStyle::Normal),
            FontStyle::Oblique
        );

        let ital = crate::test_fonts::variable_with_style_axis(*b"ital", 0.0, 0.0, 1.0, 1.0);
        let default_slot = FaceSlot::from_bytes(context, ital.clone(), 0, VariationKey::empty())
            .expect("default ital face");
        assert_eq!(
            catalog_face_style(&default_slot, FontStyle::Oblique),
            FontStyle::Normal
        );
        let named_slot =
            FaceSlot::from_bytes(context, ital, 0, VariationKey::new([(*b"ital", 1.0)]))
                .expect("italic named face");
        assert_eq!(
            catalog_face_style(&named_slot, FontStyle::Normal),
            FontStyle::Italic
        );

        let static_slot = FaceSlot::from_bytes(
            context,
            crate::test_fonts::latin(),
            0,
            VariationKey::empty(),
        )
        .expect("static face");
        assert_eq!(
            catalog_face_style(&static_slot, FontStyle::Italic),
            FontStyle::Italic,
            "fonts without style axes keep the platform-discovered style"
        );
    }

    #[test]
    fn fixture_catalog_exposes_family_weight_style_stretch_and_system_source() {
        let mut locator = locator_from_fixture(&[
            FixtureFace::Latin,
            FixtureFace::LatinMono,
            FixtureFace::Cjk,
            FixtureFace::Emoji,
        ]);
        let context = FontContext::new().expect("context");
        let catalog = locator
            .build_catalog(context.identity())
            .expect("fixture catalog");

        let family = unsafe { locator.collection.family(0) }.expect("fixture family");
        assert_eq!(
            unsafe { family.font_count() },
            4,
            "DirectWrite exposes synthetic bold/oblique fonts for a single-face TTF"
        );

        assert_eq!(
            catalog.len(),
            4,
            "only real (non-simulated) fixture faces must be cataloged"
        );
        assert_eq!(
            catalog.face_table().len(),
            4,
            "four distinct fixture faces must be indexed"
        );

        for family_index in 0..unsafe { locator.collection.family_count() } {
            let family = unsafe { locator.collection.family(family_index) }.expect("family");
            let mut real_faces = 0usize;
            for font_index in 0..unsafe { family.font_count() } {
                let font = unsafe { family.font(font_index) }.expect("font");
                if unsafe { font.simulations() } == 0 {
                    real_faces += 1;
                }
            }
            assert_eq!(real_faces, 1, "each fixture family has one real face");
        }

        let policy = FontPolicy::new();
        let resolver = FontResolver::new(&catalog, &policy);
        for (family, bytes) in [
            ("DejaVu Sans", crate::test_fonts::LATIN),
            ("DejaVu Sans Mono", crate::test_fonts::LATIN_MONO),
            ("Noto Sans SC", crate::test_fonts::CJK),
            ("Noto Emoji", crate::test_fonts::EMOJI),
        ] {
            let (resolved, source) = resolver
                .resolve_with_metadata(
                    &FontFamily::new(family),
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                    FontStretch::NORMAL,
                )
                .unwrap_or_else(|error| panic!("resolve {family}: {error}"));
            assert_eq!(source, FontSource::System);
            assert_eq!(resolved.family().as_str(), family);
            assert_eq!(resolved.weight(), FontWeight::NORMAL);
            assert_eq!(resolved.style(), FontStyle::Normal);
            assert_eq!(resolved.data().as_ref(), bytes);
            assert_ne!(resolved.face_id().resource().get(), 0);
            let slot = resolved.face_slot().expect("catalog face slot");
            assert_eq!(slot.face_index(), 0, "TTF fixture must use face 0");
            assert_eq!(slot.stretch(), FontStretch::NORMAL);
            assert!(slot.metrics().units_per_em() > 0);
        }

        assert!(catalog
            .resolve(
                &FontFamily::new("Missing Family"),
                FontWeight::NORMAL,
                FontStyle::Normal
            )
            .is_none());
    }

    #[test]
    fn fixture_collection_preserves_nonzero_face_index_and_shared_resource() {
        let mut locator = locator_from_fixture(&[FixtureFace::Collection]);
        let context = FontContext::new().expect("context");
        locator.rebuild(&context).expect("collection catalog");
        let catalog = context.catalog();
        assert_eq!(
            catalog.face_table().len(),
            2,
            "one TTC fixture must catalog exactly its two physical faces"
        );

        let policy = FontPolicy::new();
        let resolver = FontResolver::new(catalog.as_ref(), &policy);
        let (sans, sans_source) = resolver
            .resolve_with_metadata(
                &FontFamily::new("DejaVu Sans"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontStretch::NORMAL,
            )
            .expect("resolve DejaVu Sans");
        let (mono, mono_source) = resolver
            .resolve_with_metadata(
                &FontFamily::new("DejaVu Sans Mono"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontStretch::NORMAL,
            )
            .expect("resolve DejaVu Sans Mono");
        assert_eq!(sans_source, FontSource::System);
        assert_eq!(mono_source, FontSource::System);

        let sans_slot = sans.face_slot().expect("Sans slot");
        let mono_slot = mono.face_slot().expect("Mono slot");
        assert_eq!(sans_slot.face_index(), 0);
        assert_eq!(mono_slot.face_index(), 1);
        assert_eq!(
            sans_slot.id().resource(),
            mono_slot.id().resource(),
            "both DirectWrite families must share the TTC file resource identity"
        );
        assert_ne!(sans_slot.id(), mono_slot.id());

        let (cell_w, cell_h) = y901_render::cell_metrics_for(16.0);
        let engine = MyFontEngine::from_font_context(
            &context,
            &FontFamily::new("DejaVu Sans Mono"),
            FontWeight::NORMAL,
            FontStyle::Normal,
            16.0,
            y901_ui::Size::new(cell_w, cell_h),
        )
        .expect("engine from TTC catalog face");
        assert_eq!(
            engine.font_face_index_for(0),
            Some(1),
            "production catalog construction must select the non-zero collection face"
        );
    }

    #[test]
    fn fixture_catalog_expands_variable_named_instances_and_resolves_weight_axes() {
        let mut locator = locator_from_fixture(&[FixtureFace::Variable]);
        let context = FontContext::new().expect("context");
        locator.rebuild(&context).expect("variable catalog");
        let catalog = context.catalog();
        let family = FontFamily::new("Noto Sans");

        assert_eq!(
            catalog.len(),
            10,
            "DirectWrite's per-instance font objects must collapse to one default face \
             plus nine named instances"
        );
        assert_eq!(catalog.face_table().len(), 10);
        assert!(
            catalog
                .faces()
                .filter(|slot| slot.id().variation().is_empty())
                .count()
                == 1,
            "the validated default face must be cataloged exactly once"
        );
        let mut named_weights: Vec<u16> = catalog
            .faces()
            .filter_map(|slot| slot.variation_weight())
            .map(FontWeight::get)
            .collect();
        named_weights.sort_unstable();
        assert_eq!(
            named_weights,
            vec![100, 200, 300, 400, 500, 600, 700, 800, 900],
            "all nine fixture named instances must be published exactly once"
        );

        let policy = FontPolicy::new();
        let resolver = FontResolver::new(catalog.as_ref(), &policy);
        let thin_weight = FontWeight::new(100).expect("thin weight");
        let thin_variation = VariationKey::new([(*b"wdth", 100.0), (*b"wght", 100.0)]);
        let bold_variation = VariationKey::new([(*b"wdth", 100.0), (*b"wght", 700.0)]);
        let (thin, thin_source) = resolver
            .resolve_with_metadata(&family, thin_weight, FontStyle::Normal, FontStretch::NORMAL)
            .expect("resolved Thin named instance");
        let (bold, bold_source) = resolver
            .resolve_with_metadata(
                &family,
                FontWeight::BOLD,
                FontStyle::Normal,
                FontStretch::NORMAL,
            )
            .expect("resolved Bold named instance");
        let (regular, regular_source) = resolver
            .resolve_with_metadata(
                &family,
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontStretch::NORMAL,
            )
            .expect("resolved default face");

        assert_eq!(thin_source, FontSource::System);
        assert_eq!(bold_source, FontSource::System);
        assert_eq!(regular_source, FontSource::System);
        assert!(
            regular.face_id().variation().is_empty(),
            "the default face must carry the fvar default weight, not a DirectWrite \
             per-instance weight"
        );
        assert_eq!(thin.face_id().variation(), &thin_variation);
        assert_eq!(bold.face_id().variation(), &bold_variation);
        assert_eq!(thin.data().as_ref(), crate::test_fonts::VARIABLE);
        assert_eq!(bold.data().as_ref(), crate::test_fonts::VARIABLE);
        assert_eq!(thin.face_id().face_index(), 0);
        assert_eq!(bold.face_id().face_index(), 0);
        assert_eq!(thin.face_id().resource(), bold.face_id().resource());
        let thin_slot = thin.face_slot().expect("thin face slot");
        let bold_slot = bold.face_slot().expect("bold face slot");
        assert!(Arc::ptr_eq(thin_slot.resource(), bold_slot.resource()));
        assert_ne!(thin.face_id(), bold.face_id());

        let (cell_width, cell_height) = y901_render::cell_metrics_for(16.0);
        let cell = y901_ui::Size::new(cell_width, cell_height);
        let mut thin_engine = MyFontEngine::from_font_context(
            &context,
            &family,
            thin_weight,
            FontStyle::Normal,
            16.0,
            cell,
        )
        .expect("engine for Thin named instance");
        let mut bold_engine = MyFontEngine::from_font_context(
            &context,
            &family,
            FontWeight::BOLD,
            FontStyle::Normal,
            16.0,
            cell,
        )
        .expect("engine for Bold named instance");
        assert_eq!(
            thin_engine.face_slot(0).expect("thin primary").id(),
            thin.face_id()
        );
        assert_eq!(
            bold_engine.face_slot(0).expect("bold primary").id(),
            bold.face_id()
        );
        let thin_advance = thin_engine.glyph('H').expect("Thin H glyph").advance;
        let bold_advance = bold_engine.glyph('H').expect("Bold H glyph").advance;
        assert!(
            thin_advance < bold_advance,
            "weight-driven named-instance selection must rasterize distinct HVAR advances \
             (thin={thin_advance}, bold={bold_advance})"
        );
    }

    #[test]
    fn family_names_expose_localized_values_with_fallback() {
        let locator = locator_from_fixture(&[FixtureFace::Latin]);
        let family = unsafe { locator.collection.family(0) }.expect("family");
        let names = unsafe { family.family_names() }.expect("names");
        assert!(unsafe { names.count() } > 0);
        let preferred = unsafe { preferred_string(&names) }.expect("preferred name");
        assert!(!preferred.is_empty());
        assert_eq!(preferred, "DejaVu Sans");

        let bogus = super::super::wide("zz-zz");
        assert!(unsafe { names.find_locale_name(&bogus) }
            .expect("find locale")
            .is_none());
    }

    #[test]
    fn resource_cache_reuses_snapshot_for_same_font_file() {
        let mut locator = locator_from_fixture(&[FixtureFace::Latin]);
        let family = unsafe { locator.collection.family(0) }.expect("family");
        let font = unsafe { family.font(0) }.expect("font");
        let face = unsafe { font.create_face() }.expect("face");
        let first_files = unsafe { face.files() }.expect("files a");
        let second_files = unsafe { face.files() }.expect("files b");
        assert_eq!(first_files.len(), 1);
        assert_eq!(second_files.len(), 1);
        // DirectWrite 允许对同一文件返回相同底层接口指针（只增加引用计数），
        // 因此这里按完整 reference key 内容验证缓存身份，而不是比较指针。
        let first_key = unsafe { first_files[0].reference_key() }.expect("first reference key");
        let second_key = unsafe { second_files[0].reference_key() }.expect("second reference key");
        assert!(!first_key.is_empty());
        assert_eq!(first_key, second_key);
        let context = FontContextIdentity::from_nonzero(701).expect("context");

        let first = DirectWriteFontLocator::resource_for_file(
            &mut locator.resources,
            None,
            &first_files[0],
        )
        .expect("first load")
        .expect("resource");
        let second = DirectWriteFontLocator::resource_for_file(
            &mut locator.resources,
            None,
            &second_files[0],
        )
        .expect("second load")
        .expect("resource");
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(first.id(), second.id());
        assert_eq!(
            locator.resources.len(),
            1,
            "identical reference keys must share one cache entry"
        );

        let slot_a = FaceSlot::from_resource(context, Arc::clone(&first), 0, VariationKey::empty())
            .expect("slot a");
        let slot_b =
            FaceSlot::from_resource(context, Arc::clone(&second), 0, VariationKey::empty())
                .expect("slot b");
        assert_eq!(slot_a.id(), slot_b.id());
        assert!(Arc::ptr_eq(slot_a.resource(), slot_b.resource()));
    }

    #[test]
    fn resource_cache_reloads_when_cached_metadata_is_stale() {
        let mut locator = locator_from_fixture(&[FixtureFace::Latin]);
        let file = fixture_font_file(&locator);
        let key = ResourceKey(unsafe { file.reference_key() }.expect("reference key"));
        let stale = Arc::new(
            FontResourceSnapshot::from_bytes(crate::test_fonts::cjk()).expect("stale snapshot"),
        );
        locator.resources.insert(
            key.clone(),
            CachedResource {
                size: u64::MAX,
                last_write_time: Some(0),
                snapshot: Arc::clone(&stale),
            },
        );

        let loaded = DirectWriteFontLocator::resource_for_file(&mut locator.resources, None, &file)
            .expect("reload")
            .expect("resource");
        assert_ne!(
            loaded.id(),
            stale.id(),
            "stale metadata must produce a new resource snapshot"
        );
        assert_eq!(loaded.data().as_ref(), crate::test_fonts::LATIN);
        assert_eq!(locator.resources[&key].snapshot.id(), loaded.id());
    }

    #[test]
    fn fresh_resource_build_rereads_matching_metadata_cache() {
        let locator = locator_from_fixture(&[FixtureFace::Latin]);
        let file = fixture_font_file(&locator);
        let key = ResourceKey(unsafe { file.reference_key() }.expect("reference key"));
        let loader = unsafe { file.loader() }.expect("loader");
        let stream = unsafe { loader.create_stream_from_key(&key.0) }.expect("stream");
        let size = unsafe { stream.size() }.expect("size");
        let last_write_time = unsafe { stream.last_write_time() };
        let stale = Arc::new(
            FontResourceSnapshot::from_bytes(crate::test_fonts::cjk()).expect("stale snapshot"),
        );
        let mut previous_resources = HashMap::new();
        previous_resources.insert(
            key.clone(),
            CachedResource {
                size,
                last_write_time,
                snapshot: Arc::clone(&stale),
            },
        );
        let mut refreshed_resources = HashMap::new();

        let loaded = DirectWriteFontLocator::resource_for_file(
            &mut refreshed_resources,
            Some(&previous_resources),
            &file,
        )
        .expect("fresh load")
        .expect("resource");

        assert_ne!(
            loaded.id(),
            stale.id(),
            "a fresh catalog build must re-read bytes even when metadata matches"
        );
        assert_eq!(loaded.data().as_ref(), crate::test_fonts::LATIN);
        assert_eq!(refreshed_resources[&key].snapshot.id(), loaded.id());
    }

    #[test]
    fn fresh_resource_build_preserves_identity_for_unchanged_bytes() {
        let locator = locator_from_fixture(&[FixtureFace::Latin]);
        let file = fixture_font_file(&locator);
        let key = ResourceKey(unsafe { file.reference_key() }.expect("reference key"));
        let mut previous_resources = HashMap::new();
        let previous =
            DirectWriteFontLocator::resource_for_file(&mut previous_resources, None, &file)
                .expect("initial load")
                .expect("resource");
        let mut refreshed_resources = HashMap::new();

        let loaded = DirectWriteFontLocator::resource_for_file(
            &mut refreshed_resources,
            Some(&previous_resources),
            &file,
        )
        .expect("fresh load")
        .expect("resource");

        assert!(
            Arc::ptr_eq(&loaded, &previous),
            "byte-identical refresh must reuse the existing snapshot"
        );
        assert_eq!(loaded.id(), previous.id());
        assert_eq!(refreshed_resources[&key].snapshot.id(), previous.id());
    }

    #[test]
    fn fresh_collection_refresh_preserves_unchanged_snapshot_identity() {
        let context = FontContext::new().expect("context");
        let mut locator = locator_from_fixture(&[FixtureFace::Latin]);
        locator.rebuild(&context).expect("initial catalog");
        let (key, previous) = locator
            .resources
            .iter()
            .next()
            .map(|(key, cached)| (key.clone(), Arc::clone(&cached.snapshot)))
            .expect("initial resource");
        let fixture = fixture_collection(&[FixtureFace::Latin]).expect("fixture collection");
        let (_factory, collection) = fixture.into_parts();
        let collection = wrap_collection(collection);

        locator
            .refresh_collection(collection, None, &context)
            .expect("fresh collection refresh");

        let refreshed = &locator.resources[&key].snapshot;
        assert!(
            Arc::ptr_eq(refreshed, &previous),
            "refreshing an unchanged collection must preserve the resource snapshot"
        );
        assert_eq!(refreshed.id(), previous.id());
    }

    #[test]
    fn fresh_collection_refresh_rereads_matching_metadata_cache() {
        let context = FontContext::new().expect("context");
        let mut locator = locator_from_fixture(&[FixtureFace::Latin]);
        locator.rebuild(&context).expect("initial catalog");
        assert_eq!(locator.resources.len(), 1);
        let (key, size, last_write_time) = locator
            .resources
            .iter()
            .next()
            .map(|(key, cached)| (key.clone(), cached.size, cached.last_write_time))
            .expect("initial resource");
        let stale = Arc::new(
            FontResourceSnapshot::from_bytes(crate::test_fonts::cjk()).expect("stale snapshot"),
        );
        locator
            .resources
            .get_mut(&key)
            .expect("cached resource")
            .snapshot = Arc::clone(&stale);
        assert_eq!(locator.resources[&key].size, size);
        assert_eq!(locator.resources[&key].last_write_time, last_write_time);

        let fixture = fixture_collection(&[FixtureFace::Latin]).expect("fixture collection");
        let (_factory, collection) = fixture.into_parts();
        let revision_before = context.revision();

        locator
            .refresh_collection(wrap_collection(collection), None, &context)
            .expect("fresh collection refresh");

        let refreshed = &locator.resources[&key].snapshot;
        assert_ne!(
            refreshed.id(),
            stale.id(),
            "matching metadata must not bypass byte verification"
        );
        assert_eq!(refreshed.data().as_ref(), crate::test_fonts::LATIN);
        assert!(
            context.revision() > revision_before,
            "changed resource bytes must publish a new catalog revision"
        );
    }

    #[test]
    fn catalog_rebuild_is_idempotent_and_collection_replacement_is_atomic() {
        let context = FontContext::new().expect("context");
        let mut locator = locator_from_fixture(&[FixtureFace::Latin]);
        let first = locator.rebuild(&context).expect("first rebuild");
        assert_eq!(first.get(), 2);
        let first_snapshot = context.snapshot();

        let second = locator.rebuild(&context).expect("second rebuild");
        assert_eq!(
            second, first,
            "same font content must not increment revision"
        );
        assert!(first_snapshot
            .catalog()
            .resolve(
                &FontFamily::new("DejaVu Sans"),
                FontWeight::NORMAL,
                FontStyle::Normal
            )
            .is_some());
        assert!(context
            .catalog()
            .resolve(
                &FontFamily::new("DejaVu Sans"),
                FontWeight::NORMAL,
                FontStyle::Normal
            )
            .is_some());

        let fixture = fixture_collection(&[FixtureFace::Cjk]).expect("cjk fixture");
        let (factory, collection) = fixture.into_parts();
        let replaced = locator
            .install_collection_for_test(wrap_collection(collection), &context)
            .expect("replace collection");
        assert_eq!(replaced.get(), 3);
        assert!(context
            .catalog()
            .resolve(
                &FontFamily::new("Noto Sans SC"),
                FontWeight::NORMAL,
                FontStyle::Normal
            )
            .is_some());
        assert!(context
            .catalog()
            .resolve(
                &FontFamily::new("DejaVu Sans"),
                FontWeight::NORMAL,
                FontStyle::Normal
            )
            .is_none());
        assert!(
            first_snapshot
                .catalog()
                .resolve(
                    &FontFamily::new("DejaVu Sans"),
                    FontWeight::NORMAL,
                    FontStyle::Normal
                )
                .is_some(),
            "old snapshot must stay valid after replacement"
        );
        drop(factory);
    }

    #[test]
    fn empty_discovered_catalog_is_rejected_without_replacing_existing_state() {
        let context = FontContext::new().expect("context");
        let mut locator = locator_from_fixture(&[FixtureFace::Latin]);
        let first = locator.rebuild(&context).expect("first rebuild");
        let before = context.snapshot();
        let empty = FontCatalog::builder(context.identity()).build();

        assert!(matches!(
            locator.publish_catalog(empty, &context),
            Err(FontLocatorError::NoUsableFaces)
        ));
        assert_eq!(context.revision(), first);
        assert_eq!(context.catalog().len(), before.catalog().len());
    }

    #[test]
    fn system_collection_can_be_queried_with_update_refresh() {
        let factory = unsafe { Factory::create_shared() }.expect("factory");
        let first = unsafe { factory.system_font_collection_with_updates(false) }
            .expect("initial system collection");
        assert!(
            unsafe { first.family_count() } > 0,
            "Windows must expose at least one system font family"
        );
        let refreshed = unsafe { factory.system_font_collection_with_updates(true) }
            .expect("refreshed system collection");
        assert!(unsafe { refreshed.family_count() } > 0);
    }

    #[test]
    fn selected_refresh_builds_exact_catalog_and_engine_face_chain() {
        let policy = FontPolicy::with_fallback(FontFallback::new([
            FontFamily::new("Noto Sans SC"),
            FontFamily::new("Noto Emoji"),
        ]));
        let context = FontContext::with_policy(policy).expect("font context");
        let selected = [
            FontFamily::new("dejavu sans"),
            FontFamily::new("Noto Sans SC"),
        ];
        let mut locator = locator_from_fixture(&[FixtureFace::Latin]);
        let fixture =
            fixture_collection(&[FixtureFace::Latin, FixtureFace::Cjk, FixtureFace::Emoji])
                .expect("fixture collection");
        let (fixture_factory, fixture_collection) = fixture.into_parts();
        let revision = locator
            .refresh_collection(
                wrap_collection(fixture_collection),
                Some(&selected),
                &context,
            )
            .expect("selected catalog");

        assert_eq!(context.revision(), revision);
        let catalog = context.catalog();
        assert_eq!(catalog.len(), 2, "unselected Emoji family must be absent");
        assert_eq!(
            locator.resources.len(),
            2,
            "only selected font files may be loaded"
        );

        let latin = catalog
            .resolve(
                &FontFamily::new("DejaVu Sans"),
                FontWeight::NORMAL,
                FontStyle::Normal,
            )
            .expect("Latin face");
        let cjk = catalog
            .resolve(
                &FontFamily::new("Noto Sans SC"),
                FontWeight::NORMAL,
                FontStyle::Normal,
            )
            .expect("CJK face");
        assert!(
            catalog
                .resolve(
                    &FontFamily::new("Noto Emoji"),
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                )
                .is_none(),
            "unselected Emoji face must not leak into the catalog"
        );
        assert_eq!(latin.data().as_ref(), crate::test_fonts::LATIN);
        assert_eq!(cjk.data().as_ref(), crate::test_fonts::CJK);
        assert_eq!(latin.face_index(), 0);
        assert_eq!(cjk.face_index(), 0);
        assert_ne!(latin.id(), cjk.id());

        let policy = context.policy();
        let resolver = FontResolver::new(catalog.as_ref(), &policy);
        let (resolved_latin, latin_source) = resolver
            .resolve_with_metadata(
                &FontFamily::new("DejaVu Sans"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontStretch::NORMAL,
            )
            .expect("resolved Latin metadata");
        assert_eq!(latin_source, FontSource::System);
        assert_eq!(resolved_latin.family().as_str(), "DejaVu Sans");
        assert_eq!(resolved_latin.face_id(), latin.id());
        let (resolved_cjk, cjk_source) = resolver
            .resolve_with_metadata(
                &FontFamily::new("Noto Sans SC"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontStretch::NORMAL,
            )
            .expect("resolved CJK metadata");
        assert_eq!(cjk_source, FontSource::System);
        assert_eq!(resolved_cjk.family().as_str(), "Noto Sans SC");
        assert_eq!(resolved_cjk.face_id(), cjk.id());

        let (cw, ch) = y901_render::cell_metrics_for(16.0);
        let cell = y901_ui::Size::new(cw, ch);
        let mut engine = MyFontEngine::from_font_context(
            &context,
            &FontFamily::new("DejaVu Sans"),
            FontWeight::NORMAL,
            FontStyle::Normal,
            16.0,
            cell,
        )
        .expect("engine from selected catalog");
        assert_eq!(engine.font_context_identity(), context.identity());
        assert_eq!(engine.fallback_count(), 1);
        assert_eq!(engine.face_slot(0).expect("primary face").id(), latin.id());
        assert_eq!(engine.face_slot(1).expect("CJK fallback").id(), cjk.id());
        assert_eq!(engine.face_for('A'), Some(0));
        assert_eq!(engine.face_for('中'), Some(1));

        let resolution = engine
            .resolve_cluster("中")
            .expect("CJK cluster resolution");
        assert_eq!(resolution.render_slot(), 1);
        assert_eq!(resolution.render_face(), cjk.id());
        let glyph = engine.glyph('中').expect("CJK glyph");
        assert!(glyph.width > 0 && glyph.height > 0);

        let fallback = MyFontEngine::from_font_context(
            &context,
            &FontFamily::new("Missing Family"),
            FontWeight::NORMAL,
            FontStyle::Normal,
            16.0,
            cell,
        )
        .expect("policy fallback engine");
        assert_eq!(
            fallback.face_slot(0).expect("policy fallback").id(),
            cjk.id()
        );
        drop(fixture_factory);
    }

    #[test]
    fn selected_refresh_rejects_empty_result_and_preserves_catalog() {
        let context = FontContext::new().expect("font context");
        let mut locator = locator_from_fixture(&[FixtureFace::Latin, FixtureFace::Cjk]);
        let revision = locator.rebuild(&context).expect("initial catalog");
        let published = context.catalog();
        let resource_count = locator.resources.len();

        let fixture = fixture_collection(&[FixtureFace::Latin]).expect("empty selection fixture");
        let (fixture_factory, fixture_collection) = fixture.into_parts();
        let error = locator.refresh_collection(
            wrap_collection(fixture_collection),
            Some(&[FontFamily::new("Missing Family")]),
            &context,
        );

        assert!(matches!(error, Err(FontLocatorError::NoUsableFaces)));
        assert_eq!(context.revision(), revision);
        assert!(Arc::ptr_eq(&published, &context.catalog()));
        assert_eq!(locator.resources.len(), resource_count);
        drop(fixture_factory);
    }
}
