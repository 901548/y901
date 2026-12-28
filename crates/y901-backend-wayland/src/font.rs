//! Wayland 后端的字体上下文接入（私有模块）。
//!
//! 与 X11 后端使用同一套契约：Linux 上以纯 Rust 的 `fontdb` 发现文件字体，
//! 把已验证的 face 发布为 [`FontContext`] / [`FontCatalog`]，再通过
//! [`MyFontEngine::from_font_context`] 与 [`SoftBackend::new_with_font_context`]
//! 接线。目录构建失败或没有任何可用候选时，才回退旧的
//! `resolve_font_path` / `platform_fallback_paths` 路径。

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use y901_render::backend_font::{
    FaceSlot, FaceSlotError, FontCatalog, FontCatalogError, FontContext, FontContextError,
    FontContextIdentity, FontContextRevision, FontResourceId, FontResourceSnapshot, FontSource,
    VariationKey,
};
use y901_render::soft::SoftBackend;
use y901_render::MyFontEngine;
use y901_ui::{FontFallback, FontFamily, FontPolicy, FontStyle, FontWeight, Size};

/// Wayland 字体发现/目录错误。
#[derive(Debug)]
enum FontLocatorError {
    NoUsableFaces,
    Context(FontContextError),
    Catalog(FontCatalogError),
}

impl fmt::Display for FontLocatorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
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

/// 一条待验证的 file-backed face 描述。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiscoveredFace {
    pub(crate) path: PathBuf,
    pub(crate) face_index: u32,
    pub(crate) family: String,
    pub(crate) weight: FontWeight,
    pub(crate) style: FontStyle,
}

/// 文件元数据戳；除长度与 mtime 外，Unix 上还记录 dev/ino/ctime，用于发现
/// 同长度且恢复 mtime 的文件替换。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
    device: u64,
    inode: u64,
    changed_seconds: i64,
    changed_nanoseconds: i64,
}

struct CachedResource {
    stamp: FileStamp,
    snapshot: Arc<FontResourceSnapshot>,
}

/// 文件-backed Linux 字体定位器。
///
/// `fontdb` 的发现结果与已验证资源快照都在同一套窗口级对象中复用，因此
/// DPI 变化、弹层创建与字体切换重建不会重复读盘，并让未变化的字体文件
/// 保持同一个 [`FontResourceId`]。
struct WaylandFontLocator {
    resources: HashMap<PathBuf, CachedResource>,
    system_faces: Option<Vec<DiscoveredFace>>,
}

impl WaylandFontLocator {
    fn new() -> Self {
        Self {
            resources: HashMap::new(),
            system_faces: None,
        }
    }

    fn refresh_system_for_families(
        &mut self,
        families: &[FontFamily],
        context: &FontContext,
        rescan: bool,
    ) -> Result<FontContextRevision, FontLocatorError> {
        if rescan || self.system_faces.is_none() {
            self.system_faces = Some(discover_system_fonts());
        }
        let faces = self.system_faces.take().unwrap_or_default();
        let result = self.refresh_selected_impl(&faces, families, context);
        self.system_faces = Some(faces);
        result
    }

    fn refresh_selected_impl(
        &mut self,
        faces: &[DiscoveredFace],
        families: &[FontFamily],
        context: &FontContext,
    ) -> Result<FontContextRevision, FontLocatorError> {
        let catalog = self.build_catalog(faces, families, context.identity())?;
        self.publish_catalog(catalog, context)
    }

    #[cfg(test)]
    fn refresh_selected_from_faces(
        &mut self,
        faces: &[DiscoveredFace],
        families: &[FontFamily],
        context: &FontContext,
    ) -> Result<FontContextRevision, FontLocatorError> {
        self.refresh_selected_impl(faces, families, context)
    }

    fn build_catalog(
        &mut self,
        faces: &[DiscoveredFace],
        selected_families: &[FontFamily],
        context: FontContextIdentity,
    ) -> Result<FontCatalog, FontLocatorError> {
        let normalized = normalize_faces(faces);
        let mut builder = FontCatalog::builder(context);

        for face in normalized {
            if !selected_families
                .iter()
                .any(|family| family_matches(family.as_str(), &face.family))
            {
                continue;
            }
            let Some(snapshot) = self.snapshot_for(&face.path)? else {
                continue;
            };
            let base_slot = match FaceSlot::from_resource(
                context,
                snapshot,
                face.face_index,
                VariationKey::empty(),
            ) {
                Ok(slot) => Arc::new(slot),
                Err(FaceSlotError::Resource(error)) => {
                    return Err(FontLocatorError::Context(error));
                }
                Err(_) => continue,
            };
            // 单个系统字体的命名实例表损坏时只保留已验证的默认 face，
            // 不让可选实例元数据污染整个目录。
            let named_slots = base_slot.named_instance_slots().unwrap_or_default();
            let family = FontFamily::new(face.family);
            let base_weight = base_slot.default_variation_weight().unwrap_or(face.weight);
            let instances = named_slots.into_iter().filter_map(|instance| {
                let weight = match instance.variation_weight() {
                    Some(weight) => weight,
                    None if instance
                        .id()
                        .variation()
                        .iter()
                        .any(|(tag, _)| tag == *b"wght") =>
                    {
                        return None;
                    }
                    None => base_weight,
                };
                let style = instance.variation_style().unwrap_or(face.style);
                Some((weight, style, Arc::new(instance)))
            });
            let candidates =
                std::iter::once((base_weight, face.style, Arc::clone(&base_slot))).chain(instances);
            for (weight, style, slot) in candidates {
                builder.add_face_with_metadata(
                    family.clone(),
                    weight,
                    style,
                    FontSource::System,
                    slot,
                )?;
            }
        }

        Ok(builder.build())
    }

    fn publish_catalog(
        &mut self,
        catalog: FontCatalog,
        context: &FontContext,
    ) -> Result<FontContextRevision, FontLocatorError> {
        if catalog.is_empty() {
            return Err(FontLocatorError::NoUsableFaces);
        }
        let used_resources: HashSet<FontResourceId> =
            catalog.faces().map(|slot| slot.id().resource()).collect();
        let revision = context
            .replace_catalog(catalog)
            .map_err(FontLocatorError::Context)?;
        self.resources
            .retain(|_, cached| used_resources.contains(&cached.snapshot.id()));
        Ok(revision)
    }

    fn snapshot_for(
        &mut self,
        path: &Path,
    ) -> Result<Option<Arc<FontResourceSnapshot>>, FontLocatorError> {
        let Some(stamp) = file_stamp(path) else {
            return Ok(None);
        };
        if let Some(cached) = self.resources.get(path) {
            if cached.stamp == stamp {
                return Ok(Some(Arc::clone(&cached.snapshot)));
            }
        }
        let Ok(bytes) = std::fs::read(path) else {
            return Ok(None);
        };
        let snapshot = Arc::new(FontResourceSnapshot::from_bytes(bytes)?);
        let stamp = file_stamp(path).unwrap_or(stamp);
        self.resources.insert(
            path.to_path_buf(),
            CachedResource {
                stamp,
                snapshot: Arc::clone(&snapshot),
            },
        );
        Ok(Some(snapshot))
    }

    #[cfg(test)]
    fn cached_resource_count(&self) -> usize {
        self.resources.len()
    }
}

fn family_matches(candidate: &str, requested: &str) -> bool {
    candidate == requested || candidate.eq_ignore_ascii_case(requested)
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let metadata = std::fs::metadata(path).ok()?;
    Some(FileStamp {
        len: metadata.len(),
        modified: metadata.modified().ok(),
        device: metadata.dev(),
        inode: metadata.ino(),
        changed_seconds: metadata.ctime(),
        changed_nanoseconds: metadata.ctime_nsec(),
    })
}

fn normalize_faces(faces: &[DiscoveredFace]) -> Vec<DiscoveredFace> {
    let mut normalized: Vec<DiscoveredFace> = faces
        .iter()
        .map(|face| DiscoveredFace {
            path: std::fs::canonicalize(&face.path).unwrap_or_else(|_| face.path.clone()),
            ..face.clone()
        })
        .collect();
    normalized.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.face_index.cmp(&right.face_index))
            .then_with(|| left.family.cmp(&right.family))
            .then_with(|| left.weight.cmp(&right.weight))
            .then_with(|| style_order(left.style).cmp(&style_order(right.style)))
    });
    normalized.dedup();
    normalized
}

fn style_order(style: FontStyle) -> u8 {
    match style {
        FontStyle::Normal => 0,
        FontStyle::Italic => 1,
        FontStyle::Oblique => 2,
    }
}

fn discover_system_fonts() -> Vec<DiscoveredFace> {
    let mut database = fontdb::Database::new();
    database.load_system_fonts();
    let mut faces = Vec::new();
    for info in database.faces() {
        let fontdb::Source::File(path) = &info.source else {
            continue;
        };
        let Some(family) = preferred_family_name(&info.families) else {
            continue;
        };
        let Some(weight) = FontWeight::new(info.weight.0) else {
            continue;
        };
        let style = match info.style {
            fontdb::Style::Normal => FontStyle::Normal,
            fontdb::Style::Italic => FontStyle::Italic,
            fontdb::Style::Oblique => FontStyle::Oblique,
        };
        faces.push(DiscoveredFace {
            path: path.clone(),
            face_index: info.index,
            family,
            weight,
            style,
        });
    }
    normalize_faces(&faces)
}

fn preferred_family_name(families: &[(String, fontdb::Language)]) -> Option<String> {
    if let Some((name, _)) = families.iter().find(|(name, language)| {
        *language == fontdb::Language::English_UnitedStates && !name.trim().is_empty()
    }) {
        return Some(name.clone());
    }
    families
        .iter()
        .find(|(name, _)| !name.trim().is_empty())
        .map(|(name, _)| name.clone())
}

const WAYLAND_FALLBACK_FAMILY_NAMES: &[&str] = &[
    "DejaVu Sans",
    "Noto Sans",
    "Noto Sans Arabic",
    "Noto Sans Hebrew",
    "Noto Sans Devanagari",
    "Noto Sans Thai",
    "Noto Sans CJK SC",
    "Noto Sans CJK JP",
    "Noto Sans CJK KR",
    "Noto Sans CJK TC",
    "Noto Sans Symbols",
    "Noto Sans Symbols 2",
    "Noto Emoji",
    "Symbola",
    "Liberation Sans",
    "WenQuanYi Zen Hei",
    "Droid Sans Fallback",
];

const WAYLAND_LANGUAGE_FALLBACKS: &[(&str, &[&str])] = &[
    (
        "zh-hans",
        &[
            "Noto Sans CJK SC",
            "WenQuanYi Zen Hei",
            "Droid Sans Fallback",
        ],
    ),
    (
        "zh-hant",
        &[
            "Noto Sans CJK TC",
            "WenQuanYi Zen Hei",
            "Droid Sans Fallback",
        ],
    ),
    (
        "zh",
        &[
            "Noto Sans CJK SC",
            "Noto Sans CJK TC",
            "WenQuanYi Zen Hei",
            "Droid Sans Fallback",
        ],
    ),
    ("ja", &["Noto Sans CJK JP"]),
    ("ko", &["Noto Sans CJK KR"]),
    ("ar", &["Noto Sans Arabic"]),
    ("he", &["Noto Sans Hebrew"]),
    ("hi", &["Noto Sans Devanagari"]),
    ("th", &["Noto Sans Thai"]),
];

fn platform_fallback(names: &[&str]) -> FontFallback {
    FontFallback::new(names.iter().map(|name| FontFamily::new(*name)))
}

/// Wayland 的确定性 Linux 字体回退策略（与 X11 生产策略保持相同顺序）。
pub(crate) fn platform_font_policy() -> FontPolicy {
    let mut policy = FontPolicy::with_fallback(platform_fallback(WAYLAND_FALLBACK_FAMILY_NAMES));
    for (language, families) in WAYLAND_LANGUAGE_FALLBACKS {
        let language = y901_ui::FontLanguage::parse(language)
            .expect("Wayland 内置语言标签必须通过 FontLanguage 校验");
        policy.set_language_fallback(language, platform_fallback(families));
    }
    policy
}

fn build_engine_for_family(
    context: &FontContext,
    family: &str,
    size_px: f32,
    cell: Size,
    locator: &mut WaylandFontLocator,
    rescan_fonts: bool,
) -> Result<MyFontEngine, String> {
    let requested = FontFamily::new(family);
    let policy = context.policy();
    let selected = y901_render::backend_font::catalog_refresh_families(&requested, &policy);

    if let Err(error) = locator.refresh_system_for_families(&selected, context, rescan_fonts) {
        eprintln!("[y901] Wayland 系统字体目录刷新失败，将尝试旧字体路径：{error}");
    }
    match MyFontEngine::from_font_context(
        context,
        &requested,
        FontWeight::NORMAL,
        FontStyle::Normal,
        size_px,
        cell,
    ) {
        Ok(engine) => return Ok(engine),
        Err(error) => {
            eprintln!("[y901] Wayland 字体目录无可用候选，回退旧字体路径：{error}");
        }
    }

    let (primary, face_index) = y901_render::resolve_font_face(family);
    let mut engine =
        MyFontEngine::new_with_face(y901_render::load_font(&primary)?, face_index, size_px, cell)?
            .with_font_selection(requested, FontWeight::NORMAL, FontStyle::Normal);
    let registered =
        y901_render::register_platform_fallback_faces(&mut engine, &primary, face_index);
    if registered > 0 {
        eprintln!("[y901] Wayland 已注册 {registered} 个回退字体面");
    }
    engine
        .rebind_font_context(context.identity())
        .map_err(|error| format!("Wayland 字体上下文绑定失败：{error}"))?;
    Ok(engine)
}

fn build_soft_from_engine(
    width: u32,
    height: u32,
    dpi_scale: f32,
    theme: Option<y901_ui::theme::Theme>,
    context: FontContext,
    cell: Size,
    engine: MyFontEngine,
) -> Result<SoftBackend, String> {
    let engine: Box<dyn y901_render::FontEngine> = Box::new(engine);
    let mut soft = SoftBackend::new_with_font_context(
        width.max(1),
        height.max(1),
        engine,
        cell,
        theme,
        context,
    )?;
    soft.set_dpi_scale(dpi_scale);
    Ok(soft)
}

/// 窗口级字体系统：共享发现结果与资源快照缓存，构造完整 `FontContext` 软后端。
pub(crate) struct WaylandFontSystem {
    locator: WaylandFontLocator,
}

impl WaylandFontSystem {
    pub(crate) fn new() -> Self {
        Self {
            locator: WaylandFontLocator::new(),
        }
    }

    #[cfg(test)]
    fn with_faces(faces: Vec<DiscoveredFace>) -> Self {
        let mut locator = WaylandFontLocator::new();
        locator.system_faces = Some(faces);
        Self { locator }
    }

    pub(crate) fn build_soft(
        &mut self,
        width: u32,
        height: u32,
        dpi_scale: f32,
        font: &y901_runtime::FontConfig,
        theme: Option<y901_ui::theme::Theme>,
        rescan_fonts: bool,
    ) -> Result<SoftBackend, String> {
        let physical_font = (font.size() * dpi_scale).max(1.0);
        let (cw, ch) = y901_render::cell_metrics_for(physical_font);
        let cell = Size::new(cw, ch);
        let context = FontContext::with_policy(platform_font_policy())
            .map_err(|error| format!("Wayland 字体上下文初始化失败：{error}"))?;
        let engine = build_engine_for_family(
            &context,
            font.family(),
            physical_font,
            cell,
            &mut self.locator,
            rescan_fonts,
        )?;
        build_soft_from_engine(width, height, dpi_scale, theme, context, cell, engine)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use y901_render::backend_font::FontSelectionRequest;
    use y901_runtime::FontConfig;

    use crate::test_fonts;

    static NEXT_FIXTURE_DIR: AtomicUsize = AtomicUsize::new(1);

    struct FixtureFiles {
        dir: PathBuf,
        paths: Vec<PathBuf>,
    }

    impl FixtureFiles {
        fn new(entries: &[(&str, &[u8])]) -> Self {
            let base = std::env::var_os("CARGO_TARGET_DIR")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir);
            let seq = NEXT_FIXTURE_DIR.fetch_add(1, Ordering::Relaxed);
            let dir = base
                .join("y901-wayland-font-fixtures-test")
                .join(format!("{}-{seq}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("create Wayland font fixture directory");
            let mut paths = Vec::with_capacity(entries.len());
            for (name, bytes) in entries {
                let path = dir.join(name);
                std::fs::write(&path, bytes).expect("write Wayland font fixture");
                paths.push(path);
            }
            Self { dir, paths }
        }
    }

    impl Drop for FixtureFiles {
        fn drop(&mut self) {
            for path in &self.paths {
                let _ = std::fs::remove_file(path);
            }
            let _ = std::fs::remove_dir(&self.dir);
        }
    }

    fn face(path: &Path, family: &str, weight: FontWeight, style: FontStyle) -> DiscoveredFace {
        DiscoveredFace {
            path: path.to_path_buf(),
            face_index: 0,
            family: family.to_string(),
            weight,
            style,
        }
    }

    fn fixture_faces(files: &FixtureFiles) -> Vec<DiscoveredFace> {
        vec![
            face(
                &files.paths[0],
                "DejaVu Sans",
                FontWeight::NORMAL,
                FontStyle::Normal,
            ),
            face(
                &files.paths[1],
                "DejaVu Sans",
                FontWeight::BOLD,
                FontStyle::Normal,
            ),
            face(
                &files.paths[2],
                "DejaVu Sans",
                FontWeight::NORMAL,
                FontStyle::Italic,
            ),
            face(
                &files.paths[3],
                "Noto Sans CJK SC",
                FontWeight::NORMAL,
                FontStyle::Normal,
            ),
            face(
                &files.paths[4],
                "Noto Emoji",
                FontWeight::NORMAL,
                FontStyle::Normal,
            ),
            face(
                &files.paths[5],
                "Y901 Locale Test",
                FontWeight::NORMAL,
                FontStyle::Normal,
            ),
        ]
    }

    #[test]
    fn platform_policy_is_deterministic_and_prioritizes_latin_then_cjk() {
        let policy = platform_font_policy();
        let families = policy.fallback().families();
        assert!(
            families.len() >= 12,
            "Wayland production policy must provide a broad deterministic fallback list"
        );
        assert_eq!(families.first(), Some(&FontFamily::new("DejaVu Sans")));
        assert!(families.contains(&FontFamily::new("Noto Sans CJK SC")));
        assert!(families.contains(&FontFamily::new("Noto Emoji")));
        assert_eq!(policy, platform_font_policy());
    }

    #[test]
    fn font_system_enables_styled_selection_and_reuses_resource_identity() {
        let files = FixtureFiles::new(&[
            ("latin.ttf", test_fonts::LATIN),
            ("bold.ttf", test_fonts::LATIN),
            ("italic.ttf", test_fonts::LATIN),
            ("cjk.ttf", test_fonts::CJK),
            ("emoji.ttf", test_fonts::EMOJI),
            ("locale.ttf", test_fonts::LOCALE),
        ]);
        let mut fonts = WaylandFontSystem::with_faces(fixture_faces(&files));

        let latin_font = FontConfig::new("DejaVu Sans", 16.0);
        let soft = fonts
            .build_soft(160, 80, 1.0, &latin_font, None, false)
            .expect("catalog-backed Wayland soft backend");
        assert!(
            soft.font_engine().styled_font_selection_supported(),
            "catalog-backed engine must support per-request styled selection"
        );
        let context_identity = soft.font_context().identity();
        assert_eq!(
            soft.font_engine().font_context_identity(),
            Some(context_identity)
        );

        let catalog = soft.font_context().catalog();
        let normal_read = soft
            .font_engine()
            .font_selection_faces(&FontSelectionRequest::new(
                "DejaVu Sans",
                FontWeight::NORMAL,
                FontStyle::Normal,
            ))
            .expect("normal selection chain");
        let bold = soft
            .font_engine()
            .font_selection_faces(&FontSelectionRequest::new(
                "DejaVu Sans",
                FontWeight::BOLD,
                FontStyle::Normal,
            ))
            .expect("bold selection chain");
        let italic = soft
            .font_engine()
            .font_selection_faces(&FontSelectionRequest::new(
                "DejaVu Sans",
                FontWeight::NORMAL,
                FontStyle::Italic,
            ))
            .expect("italic selection chain");
        let expected_normal = catalog
            .resolve(
                &FontFamily::new("DejaVu Sans"),
                FontWeight::NORMAL,
                FontStyle::Normal,
            )
            .expect("normal catalog face");
        let expected_bold = catalog
            .resolve(
                &FontFamily::new("DejaVu Sans"),
                FontWeight::BOLD,
                FontStyle::Normal,
            )
            .expect("bold catalog face");
        let expected_italic = catalog
            .resolve(
                &FontFamily::new("DejaVu Sans"),
                FontWeight::NORMAL,
                FontStyle::Italic,
            )
            .expect("italic catalog face");
        assert_eq!(normal_read[0].id(), expected_normal.id());
        assert_eq!(bold[0].id(), expected_bold.id());
        assert_eq!(italic[0].id(), expected_italic.id());
        assert_eq!(
            bold[0].id().resource(),
            expected_bold.id().resource(),
            "weight request must select the matching face resource"
        );
        assert_eq!(
            italic[0].id().resource(),
            expected_italic.id().resource(),
            "style request must select the matching face resource"
        );
        assert_ne!(
            expected_normal.id().resource(),
            expected_bold.id().resource()
        );
        assert_ne!(
            expected_normal.id().resource(),
            expected_italic.id().resource()
        );

        let cjk = soft
            .font_engine()
            .font_selection_faces(&FontSelectionRequest::new(
                "Noto Sans CJK SC",
                FontWeight::NORMAL,
                FontStyle::Normal,
            ))
            .expect("CJK selection chain");
        assert_eq!(cjk[0].data().as_ref(), test_fonts::CJK);
        let missing_family = soft
            .font_engine()
            .font_selection_faces(&FontSelectionRequest::new(
                "Definitely Missing Family",
                FontWeight::NORMAL,
                FontStyle::Normal,
            ))
            .expect("policy fallback chain");
        assert_eq!(
            missing_family[0].data().as_ref(),
            test_fonts::LATIN,
            "missing family must resolve through the deterministic policy fallback"
        );

        let first_resource = normal_read[0].id().resource();
        let rebuilt = fonts
            .build_soft(320, 160, 2.0, &latin_font, None, false)
            .expect("2x rebuild must reuse cached font snapshots");
        assert_ne!(
            rebuilt.font_context().identity(),
            context_identity,
            "each rebuilt backend owns a fresh context identity"
        );
        assert!((rebuilt.dpi_scale() - 2.0).abs() < f32::EPSILON);
        let rebuilt_faces = rebuilt
            .font_engine()
            .font_selection_faces(&FontSelectionRequest::new(
                "DejaVu Sans",
                FontWeight::NORMAL,
                FontStyle::Normal,
            ))
            .expect("rebuilt selection chain");
        assert_eq!(
            rebuilt_faces[0].id().resource(),
            first_resource,
            "scale rebuild must keep unchanged file resource identities"
        );

        let locale_font = FontConfig::new("Y901 Locale Test", 16.0);
        let locale_backend = fonts
            .build_soft(160, 80, 1.0, &locale_font, None, false)
            .expect("locale-backed Wayland soft backend");
        assert!(locale_backend
            .font_engine()
            .styled_font_selection_supported());

        #[cfg(feature = "shaping")]
        {
            use y901_ui::{FontLanguage, TextDirection, TextMetrics, TypographyStyle};

            assert!(TextMetrics::styled_metrics_supported(&locale_backend));
            let neutral = TypographyStyle::new("Y901 Locale Test").with_size(16.0);
            let turkish = neutral
                .clone()
                .with_language(FontLanguage::parse("tr").expect("Turkish language tag"));
            let neutral_layout = TextMetrics::shaped_line_full_directional_styled(
                &locale_backend,
                "a",
                &neutral,
                TextDirection::Auto,
            )
            .expect("neutral styled Wayland layout");
            let turkish_layout = TextMetrics::shaped_line_full_directional_styled(
                &locale_backend,
                "a",
                &turkish,
                TextDirection::Auto,
            )
            .expect("Turkish styled Wayland layout");
            assert_eq!(neutral_layout.glyphs.len(), 1);
            assert_eq!(turkish_layout.glyphs.len(), 1);
            assert_eq!(
                neutral_layout.glyphs[0].glyph, 1,
                "neutral shaping must keep the cmap glyph for a"
            );
            assert_eq!(
                turkish_layout.glyphs[0].glyph, 2,
                "TRK locl must map a to b under the Turkish request"
            );
        }
    }

    #[test]
    fn locator_filters_families_reloads_changed_files_and_evicts_resources() {
        let files = FixtureFiles::new(&[
            ("latin.ttf", test_fonts::LATIN),
            ("cjk.ttf", test_fonts::CJK),
            ("emoji.ttf", test_fonts::EMOJI),
        ]);
        let faces = vec![
            face(
                &files.paths[0],
                "DejaVu Sans",
                FontWeight::NORMAL,
                FontStyle::Normal,
            ),
            face(
                &files.paths[1],
                "Noto Sans CJK SC",
                FontWeight::NORMAL,
                FontStyle::Normal,
            ),
            face(
                &files.paths[2],
                "Noto Emoji",
                FontWeight::NORMAL,
                FontStyle::Normal,
            ),
        ];
        let selected = [
            FontFamily::new("DejaVu Sans"),
            FontFamily::new("Noto Sans CJK SC"),
        ];
        let policy =
            FontPolicy::with_fallback(FontFallback::new([FontFamily::new("Noto Sans CJK SC")]));
        let context = FontContext::with_policy(policy.clone()).expect("first context");
        let mut locator = WaylandFontLocator::new();

        locator
            .refresh_selected_from_faces(&faces, &selected, &context)
            .expect("initial selected catalog");
        assert_eq!(context.catalog().len(), 2);
        assert!(context
            .catalog()
            .resolve(
                &FontFamily::new("Noto Emoji"),
                FontWeight::NORMAL,
                FontStyle::Normal,
            )
            .is_none());
        assert_eq!(locator.cached_resource_count(), 2);
        let latin_resource = context
            .catalog()
            .resolve(
                &FontFamily::new("DejaVu Sans"),
                FontWeight::NORMAL,
                FontStyle::Normal,
            )
            .expect("latin face")
            .id()
            .resource();
        let cjk_resource = context
            .catalog()
            .resolve(
                &FontFamily::new("Noto Sans CJK SC"),
                FontWeight::NORMAL,
                FontStyle::Normal,
            )
            .expect("CJK face")
            .id()
            .resource();

        let second_context = FontContext::with_policy(policy.clone()).expect("second context");
        locator
            .refresh_selected_from_faces(&faces, &selected, &second_context)
            .expect("unchanged refresh");
        assert_ne!(context.identity(), second_context.identity());
        assert_eq!(
            second_context
                .catalog()
                .resolve(
                    &FontFamily::new("DejaVu Sans"),
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                )
                .expect("cached latin face")
                .id()
                .resource(),
            latin_resource
        );
        assert_eq!(locator.cached_resource_count(), 2);

        std::fs::write(&files.paths[0], test_fonts::LATIN_MONO)
            .expect("replace latin fixture bytes");
        let third_context = FontContext::with_policy(policy.clone()).expect("third context");
        locator
            .refresh_selected_from_faces(&faces, &selected, &third_context)
            .expect("refresh after file change");
        let changed_latin = third_context
            .catalog()
            .resolve(
                &FontFamily::new("DejaVu Sans"),
                FontWeight::NORMAL,
                FontStyle::Normal,
            )
            .expect("changed latin face");
        assert_ne!(
            changed_latin.id().resource(),
            latin_resource,
            "changed file bytes must allocate a new resource identity"
        );
        assert_eq!(changed_latin.data().as_ref(), test_fonts::LATIN_MONO);
        assert_eq!(
            third_context
                .catalog()
                .resolve(
                    &FontFamily::new("Noto Sans CJK SC"),
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                )
                .expect("unchanged CJK face")
                .id()
                .resource(),
            cjk_resource,
            "unchanged file must keep its resource identity"
        );

        let fourth_context = FontContext::with_policy(policy).expect("fourth context");
        locator
            .refresh_selected_from_faces(
                &faces[1..2],
                &[FontFamily::new("Noto Sans CJK SC")],
                &fourth_context,
            )
            .expect("CJK-only catalog");
        assert_eq!(fourth_context.catalog().len(), 1);
        assert_eq!(
            locator.cached_resource_count(),
            1,
            "removed faces must release their cached snapshots"
        );

        let revision = fourth_context.revision();
        let error = locator
            .refresh_selected_from_faces(&[], &selected, &fourth_context)
            .expect_err("empty refresh must fail closed");
        assert!(matches!(error, FontLocatorError::NoUsableFaces));
        assert_eq!(fourth_context.catalog().len(), 1);
        assert_eq!(fourth_context.revision(), revision);
    }

    #[test]
    fn locator_reloads_same_length_file_replacement_with_restored_mtime() {
        let files = FixtureFiles::new(&[("latin.ttf", test_fonts::LATIN)]);
        let faces = vec![face(
            &files.paths[0],
            "DejaVu Sans",
            FontWeight::NORMAL,
            FontStyle::Normal,
        )];
        let selected = [FontFamily::new("DejaVu Sans")];
        let policy = FontPolicy::default();
        let context = FontContext::with_policy(policy.clone()).expect("initial context");
        let mut locator = WaylandFontLocator::new();
        locator
            .refresh_selected_from_faces(&faces, &selected, &context)
            .expect("initial catalog");
        let initial = context
            .catalog()
            .resolve(
                &FontFamily::new("DejaVu Sans"),
                FontWeight::NORMAL,
                FontStyle::Normal,
            )
            .expect("initial face")
            .clone();
        let initial_mtime = std::fs::metadata(&files.paths[0])
            .and_then(|metadata| metadata.modified())
            .expect("initial mtime");

        // 文件时间戳可能只有毫秒/秒级粒度；先跨过一个 tick，确保替换后的
        // ctime 可以与初始 ctime 区分，再验证同长度、同 mtime 的替换。
        std::thread::sleep(std::time::Duration::from_millis(1_200));
        let mut replacement = test_fonts::LATIN_MONO.to_vec();
        replacement.resize(test_fonts::LATIN.len(), 0);
        std::fs::write(&files.paths[0], &replacement).expect("replace same-length bytes");
        std::fs::OpenOptions::new()
            .write(true)
            .open(&files.paths[0])
            .and_then(|file| file.set_modified(initial_mtime))
            .expect("restore original mtime");

        let refreshed_context = FontContext::with_policy(policy).expect("refreshed context");
        locator
            .refresh_selected_from_faces(&faces, &selected, &refreshed_context)
            .expect("refreshed catalog");
        let refreshed = refreshed_context
            .catalog()
            .resolve(
                &FontFamily::new("DejaVu Sans"),
                FontWeight::NORMAL,
                FontStyle::Normal,
            )
            .expect("refreshed face");

        assert_ne!(
            refreshed.id().resource(),
            initial.id().resource(),
            "same-length replacement must allocate a new resource identity"
        );
        assert_eq!(refreshed.data().as_ref(), replacement.as_slice());
    }
}

#[cfg(test)]
mod platform_policy_tests {
    use super::{platform_font_policy, WAYLAND_FALLBACK_FAMILY_NAMES};
    use std::sync::Arc;
    use y901_render::backend_font::{
        catalog_refresh_families, FaceSlot, FontCatalog, FontContext, FontResolver, FontStretch,
        VariationKey,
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
    fn production_policy_maps_languages_within_the_global_family_list() {
        let policy = platform_font_policy();
        assert_eq!(
            language_names(&policy, "zh-hans"),
            [
                "Noto Sans CJK SC",
                "WenQuanYi Zen Hei",
                "Droid Sans Fallback",
            ]
        );
        assert_eq!(
            language_names(&policy, "zh-hant"),
            [
                "Noto Sans CJK TC",
                "WenQuanYi Zen Hei",
                "Droid Sans Fallback",
            ]
        );
        assert_eq!(
            language_names(&policy, "zh"),
            [
                "Noto Sans CJK SC",
                "Noto Sans CJK TC",
                "WenQuanYi Zen Hei",
                "Droid Sans Fallback",
            ]
        );
        assert_eq!(language_names(&policy, "ja"), ["Noto Sans CJK JP"]);
        assert_eq!(language_names(&policy, "ko"), ["Noto Sans CJK KR"]);
        assert_eq!(language_names(&policy, "ar"), ["Noto Sans Arabic"]);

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
                    "mapped family {family} must exist in the Wayland fallback list"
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
        assert_eq!(zh_hant_tw.first(), Some(&"Noto Sans CJK TC"));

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
        expected.extend(WAYLAND_FALLBACK_FAMILY_NAMES);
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
                ("DejaVu Sans", crate::test_fonts::LATIN),
                ("Noto Sans CJK SC", crate::test_fonts::CJK),
                ("Noto Sans CJK TC", crate::test_fonts::CJK),
                ("Noto Sans CJK JP", crate::test_fonts::CJK),
                ("Noto Sans CJK KR", crate::test_fonts::CJK),
                ("Noto Sans Arabic", crate::test_fonts::LATIN),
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

        assert_eq!(first(None), "DejaVu Sans");
        assert_eq!(first(Some("zh-hans-cn")), "Noto Sans CJK SC");
        assert_eq!(first(Some("zh-hant-tw")), "Noto Sans CJK TC");
        assert_eq!(first(Some("ja")), "Noto Sans CJK JP");
        assert_eq!(first(Some("ko")), "Noto Sans CJK KR");
        assert_eq!(first(Some("ar")), "Noto Sans Arabic");
        assert_eq!(first(Some("eo")), "DejaVu Sans");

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
