//! Linux 系统字体发现与定位（P2.3，私有基础设施）。
//!
//! 发现层在 Linux 上使用纯 Rust 的 `fontdb` 枚举文件字体；核心层负责把
//! 文件-backed face 转换为已验证的 [`FaceSlot`]、按确定性顺序构建
//! [`FontCatalog`]，并在内容变化或系统字体更新后原子刷新 [`FontContext`]。
//!
//! 本模块与 P2.2 的 DirectWrite locator 对称：只负责发现、资源身份与目录发布，
//! 不替换现有 shaping/rasterization 路径，也不向 renderer/UI 通用层引入 Linux
//! 系统依赖。

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use y901_render::backend_font::{
    FaceSlot, FaceSlotError, FontCatalog, FontCatalogError, FontContext, FontContextError,
    FontContextIdentity, FontContextRevision, FontResourceId, FontResourceSnapshot, FontSource,
    VariationKey,
};
use y901_ui::{FontFamily, FontStyle, FontWeight};

/// Linux 字体发现/定位错误。
#[derive(Debug)]
pub(crate) enum FontLocatorError {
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
///
/// `weight` / `style` 来自发现层（Linux 上为 `fontdb` 对 OS/2 与 `post` 表的
/// 解析结果）；真正的字节有效性、collection face index 与精确 stretch 仍由
/// [`FaceSlot::from_resource`] 中的 `ttf-parser` 验证。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiscoveredFace {
    pub(crate) path: PathBuf,
    pub(crate) face_index: u32,
    pub(crate) family: String,
    pub(crate) weight: FontWeight,
    pub(crate) style: FontStyle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
}

struct CachedResource {
    stamp: FileStamp,
    snapshot: Arc<FontResourceSnapshot>,
}

/// Linux 系统字体定位器：按文件元数据缓存资源快照并构建/发布 `FontCatalog`。
///
/// 未变化的字体文件复用同一个 [`FontResourceSnapshot`]，因此重复刷新保持
/// [`FontResourceId`] 稳定；文件大小或 mtime 变化时重新读取字节并产生新 ID。
pub(crate) struct LinuxFontLocator {
    resources: HashMap<PathBuf, CachedResource>,
    #[cfg(target_os = "linux")]
    system_faces: Option<Vec<DiscoveredFace>>,
}

impl LinuxFontLocator {
    pub(crate) fn new() -> Self {
        Self {
            resources: HashMap::new(),
            #[cfg(target_os = "linux")]
            system_faces: None,
        }
    }

    /// 从当前发现结果重建 catalog 并原子发布到 `context`。
    ///
    /// catalog 为空、构建失败或上下文拒绝发布时，旧 catalog / revision / 资源
    /// 缓存均保持不变。
    pub(crate) fn refresh_from_faces(
        &mut self,
        faces: &[DiscoveredFace],
        context: &FontContext,
    ) -> Result<FontContextRevision, FontLocatorError> {
        let catalog = self.build_catalog(faces, context.identity())?;
        self.publish_catalog(catalog, context)
    }

    /// 只构建并发布指定字族（ASCII 大小写不敏感）的目录。
    pub(crate) fn refresh_selected_from_faces(
        &mut self,
        faces: &[DiscoveredFace],
        families: &[FontFamily],
        context: &FontContext,
    ) -> Result<FontContextRevision, FontLocatorError> {
        let catalog = self.build_catalog_filtered(faces, context.identity(), Some(families))?;
        self.publish_catalog(catalog, context)
    }

    /// 只构建 catalog，不发布到上下文。
    pub(crate) fn build_catalog(
        &mut self,
        faces: &[DiscoveredFace],
        context: FontContextIdentity,
    ) -> Result<FontCatalog, FontLocatorError> {
        self.build_catalog_filtered(faces, context, None)
    }

    fn build_catalog_filtered(
        &mut self,
        faces: &[DiscoveredFace],
        context: FontContextIdentity,
        selected_families: Option<&[FontFamily]>,
    ) -> Result<FontCatalog, FontLocatorError> {
        let normalized = normalize_faces(faces);
        let mut builder = FontCatalog::builder(context);

        for face in normalized {
            if let Some(selected) = selected_families {
                if !selected
                    .iter()
                    .any(|family| family_matches(family.as_str(), &face.family))
                {
                    continue;
                }
            }
            let Some(snapshot) = self.snapshot_for(&face.path)? else {
                continue;
            };
            let slot = match FaceSlot::from_resource(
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
            builder.add_face_with_metadata(
                FontFamily::new(face.family),
                face.weight,
                face.style,
                FontSource::System,
                slot,
            )?;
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

    /// 重新扫描 Linux 系统字体并发布新 catalog（系统字体变化处理）。
    #[cfg(target_os = "linux")]
    pub(crate) fn refresh_system(
        &mut self,
        context: &FontContext,
    ) -> Result<FontContextRevision, FontLocatorError> {
        let faces = discover_system_fonts();
        self.refresh_from_faces(&faces, context)
    }

    /// 从系统字体发现结果中只加载指定字族并原子发布目录。
    ///
    /// `rescan` 为假时复用上次 `fontdb` 的发现结果；未变化的资源文件仍直接
    /// 复用已验证快照，因此 DPI/弹层重建不会重复读盘。
    #[cfg(target_os = "linux")]
    pub(crate) fn refresh_system_for_families(
        &mut self,
        families: &[FontFamily],
        context: &FontContext,
        rescan: bool,
    ) -> Result<FontContextRevision, FontLocatorError> {
        if rescan || self.system_faces.is_none() {
            self.system_faces = Some(discover_system_fonts());
        }
        let faces = self
            .system_faces
            .take()
            .expect("system font discovery initialized above");
        let result = self.refresh_selected_from_faces(&faces, families, context);
        self.system_faces = Some(faces);
        result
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

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_fonts;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;
    use y901_render::backend_font::{FontResolver, FontStretch};
    use y901_render::MyFontEngine;

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

    struct TempFontFile {
        path: PathBuf,
    }

    impl TempFontFile {
        fn new(label: &str, bytes: &[u8]) -> Self {
            let seq = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "y901-x11-font-locator-{}-{}-{}.font",
                std::process::id(),
                seq,
                label
            ));
            std::fs::write(&path, bytes).expect("write temp font");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }

        fn rewrite(&self, bytes: &[u8]) {
            std::fs::write(&self.path, bytes).expect("rewrite temp font");
            let bumped = SystemTime::now() + Duration::from_secs(5);
            let file = std::fs::OpenOptions::new()
                .write(true)
                .open(&self.path)
                .expect("open temp font");
            file.set_modified(bumped).expect("bump temp font mtime");
        }
    }

    impl Drop for TempFontFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    fn face(
        path: &Path,
        face_index: u32,
        family: &str,
        weight: FontWeight,
        style: FontStyle,
    ) -> DiscoveredFace {
        DiscoveredFace {
            path: path.to_path_buf(),
            face_index,
            family: family.to_string(),
            weight,
            style,
        }
    }

    #[test]
    fn catalog_build_is_deterministic_and_deduplicates() {
        let latin = TempFontFile::new("latin", &test_fonts::latin());
        let cjk = TempFontFile::new("cjk", &test_fonts::cjk());
        let faces = vec![
            face(
                cjk.path(),
                0,
                "Noto Sans SC",
                FontWeight::NORMAL,
                FontStyle::Normal,
            ),
            face(
                latin.path(),
                0,
                "DejaVu Sans",
                FontWeight::NORMAL,
                FontStyle::Normal,
            ),
            face(
                latin.path(),
                0,
                "DejaVu Sans",
                FontWeight::NORMAL,
                FontStyle::Normal,
            ),
        ];

        let context = FontContext::new().expect("font context");
        let mut locator = LinuxFontLocator::new();
        let first = locator
            .build_catalog(&faces, context.identity())
            .expect("first catalog");
        let mut reversed = faces.clone();
        reversed.reverse();
        let second = locator
            .build_catalog(&reversed, context.identity())
            .expect("second catalog");

        assert_eq!(first.len(), 2);
        assert_eq!(first, second);
        assert!(
            format!("{first:?}").contains("System"),
            "catalog faces must be tagged as system fonts"
        );
        let resolved = first
            .resolve(
                &FontFamily::new("DejaVu Sans"),
                FontWeight::NORMAL,
                FontStyle::Normal,
            )
            .expect("resolved face");
        assert_eq!(resolved.face_index(), 0);
    }

    #[test]
    fn refresh_publishes_catalog_once_and_is_noop_when_unchanged() {
        let latin = TempFontFile::new("latin", &test_fonts::latin());
        let faces = vec![face(
            latin.path(),
            0,
            "DejaVu Sans",
            FontWeight::NORMAL,
            FontStyle::Normal,
        )];
        let context = FontContext::new().expect("font context");
        let initial = context.revision();
        let mut locator = LinuxFontLocator::new();

        let first = locator
            .refresh_from_faces(&faces, &context)
            .expect("first refresh");
        assert_ne!(first, initial);
        assert_eq!(context.catalog().len(), 1);

        let second = locator
            .refresh_from_faces(&faces, &context)
            .expect("second refresh");
        assert_eq!(second, first);
        assert_eq!(locator.cached_resource_count(), 1);
    }

    #[test]
    fn refresh_keeps_ttc_face_indices_and_skips_invalid_faces() {
        let ttc = TempFontFile::new("ttc", &test_fonts::ttc());
        let corrupt = TempFontFile::new("corrupt", b"not a font");
        let faces = vec![
            face(
                ttc.path(),
                1,
                "DejaVu Sans Mono",
                FontWeight::NORMAL,
                FontStyle::Normal,
            ),
            face(
                ttc.path(),
                9,
                "Out Of Range",
                FontWeight::NORMAL,
                FontStyle::Normal,
            ),
            face(
                corrupt.path(),
                0,
                "Corrupt",
                FontWeight::NORMAL,
                FontStyle::Normal,
            ),
        ];
        let context = FontContext::new().expect("font context");
        let mut locator = LinuxFontLocator::new();

        locator
            .refresh_from_faces(&faces, &context)
            .expect("refresh");

        let catalog = context.catalog();
        assert_eq!(catalog.len(), 1);
        let resolved = catalog
            .resolve(
                &FontFamily::new("DejaVu Sans Mono"),
                FontWeight::NORMAL,
                FontStyle::Normal,
            )
            .expect("TTC face 1");
        assert_eq!(resolved.face_index(), 1);
        assert!(catalog.faces().all(|slot| slot.face_index() != 9));
    }

    #[test]
    fn empty_refresh_fails_closed_and_preserves_previous_catalog() {
        let latin = TempFontFile::new("latin", &test_fonts::latin());
        let faces = vec![face(
            latin.path(),
            0,
            "DejaVu Sans",
            FontWeight::NORMAL,
            FontStyle::Normal,
        )];
        let context = FontContext::new().expect("font context");
        let mut locator = LinuxFontLocator::new();
        let revision = locator
            .refresh_from_faces(&faces, &context)
            .expect("first refresh");
        let published = context.catalog();

        assert!(matches!(
            locator.refresh_from_faces(&[], &context),
            Err(FontLocatorError::NoUsableFaces)
        ));
        assert_eq!(context.revision(), revision);
        assert!(Arc::ptr_eq(&published, &context.catalog()));
        assert_eq!(locator.cached_resource_count(), 1);
    }

    #[test]
    fn file_change_reloads_resource_and_unchanged_refresh_reuses_identity() {
        let font = TempFontFile::new("changing", &test_fonts::latin());
        let faces = vec![face(
            font.path(),
            0,
            "DejaVu Sans",
            FontWeight::NORMAL,
            FontStyle::Normal,
        )];
        let context = FontContext::new().expect("font context");
        let mut locator = LinuxFontLocator::new();

        let first_revision = locator
            .refresh_from_faces(&faces, &context)
            .expect("first refresh");
        let first = context.catalog();
        let first_id = first.faces().next().expect("first face").id().resource();
        let first_len = first.faces().next().expect("first face").data().len();

        let second_revision = locator
            .refresh_from_faces(&faces, &context)
            .expect("second refresh");
        assert_eq!(second_revision, first_revision);
        assert_eq!(
            context
                .catalog()
                .faces()
                .next()
                .expect("second face")
                .id()
                .resource(),
            first_id
        );

        font.rewrite(&test_fonts::cjk());
        let third_revision = locator
            .refresh_from_faces(&faces, &context)
            .expect("third refresh");
        assert_ne!(third_revision, first_revision);
        let third = context.catalog();
        let third_id = third.faces().next().expect("third face").id().resource();
        assert_ne!(third_id, first_id);
        assert_ne!(
            third.faces().next().expect("third face").data().len(),
            first_len
        );
        assert_eq!(
            first.faces().next().expect("old face").data().len(),
            first_len,
            "previous published snapshot must remain intact"
        );
        assert_eq!(locator.cached_resource_count(), 1);
    }

    #[test]
    fn removed_faces_evict_unused_resources_after_publish() {
        let latin = TempFontFile::new("latin", &test_fonts::latin());
        let mono = TempFontFile::new("mono", &test_fonts::latin_mono());
        let both = vec![
            face(
                latin.path(),
                0,
                "DejaVu Sans",
                FontWeight::NORMAL,
                FontStyle::Normal,
            ),
            face(
                mono.path(),
                0,
                "DejaVu Sans Mono",
                FontWeight::NORMAL,
                FontStyle::Normal,
            ),
        ];
        let context = FontContext::new().expect("font context");
        let mut locator = LinuxFontLocator::new();

        let first = locator
            .refresh_from_faces(&both, &context)
            .expect("both faces");
        let old_catalog = context.catalog();
        assert_eq!(old_catalog.len(), 2);
        assert_eq!(locator.cached_resource_count(), 2);

        let second = locator
            .refresh_from_faces(&both[..1], &context)
            .expect("one face");
        assert_ne!(second, first);
        assert_eq!(context.catalog().len(), 1);
        assert_eq!(locator.cached_resource_count(), 1);
        assert_eq!(old_catalog.len(), 2);
    }

    #[test]
    fn metadata_change_rebuilds_catalog_without_new_resource_identity() {
        let latin = TempFontFile::new("latin", &test_fonts::latin());
        let normal = vec![face(
            latin.path(),
            0,
            "DejaVu Sans",
            FontWeight::NORMAL,
            FontStyle::Normal,
        )];
        let bold = vec![face(
            latin.path(),
            0,
            "DejaVu Sans",
            FontWeight::BOLD,
            FontStyle::Italic,
        )];
        let context = FontContext::new().expect("font context");
        let mut locator = LinuxFontLocator::new();

        let first = locator
            .refresh_from_faces(&normal, &context)
            .expect("normal refresh");
        let first_id = context
            .catalog()
            .faces()
            .next()
            .expect("normal face")
            .id()
            .resource();
        let second = locator
            .refresh_from_faces(&bold, &context)
            .expect("bold refresh");

        assert_ne!(second, first);
        let catalog = context.catalog();
        assert_eq!(catalog.len(), 1);
        let resolved = catalog
            .resolve(
                &FontFamily::new("DejaVu Sans"),
                FontWeight::BOLD,
                FontStyle::Italic,
            )
            .expect("bold italic face");
        assert_eq!(resolved.id().resource(), first_id);
    }

    #[test]
    fn selected_refresh_keeps_only_requested_families_and_drives_engine_fallback() {
        let latin = TempFontFile::new("latin", &test_fonts::latin());
        let cjk = TempFontFile::new("cjk", &test_fonts::cjk());
        let emoji = TempFontFile::new("emoji", &test_fonts::emoji());
        let faces = vec![
            face(
                latin.path(),
                0,
                "DejaVu Sans",
                FontWeight::NORMAL,
                FontStyle::Normal,
            ),
            face(
                cjk.path(),
                0,
                "Noto Sans SC",
                FontWeight::NORMAL,
                FontStyle::Normal,
            ),
            face(
                emoji.path(),
                0,
                "Noto Emoji",
                FontWeight::NORMAL,
                FontStyle::Normal,
            ),
        ];
        let policy = y901_ui::FontPolicy::with_fallback(y901_ui::FontFallback::new([
            FontFamily::new("Noto Sans SC"),
            FontFamily::new("Noto Emoji"),
        ]));
        let context = FontContext::with_policy(policy).expect("font context");
        let selected = [
            FontFamily::new("dejavu sans"),
            FontFamily::new("Noto Sans SC"),
        ];
        let mut locator = LinuxFontLocator::new();
        locator
            .refresh_selected_from_faces(&faces, &selected, &context)
            .expect("selected catalog");

        let catalog = context.catalog();
        assert_eq!(catalog.len(), 2, "unselected Emoji family must be absent");
        assert_eq!(
            locator.cached_resource_count(),
            2,
            "only selected font files may be loaded"
        );
        let primary = catalog
            .resolve(
                &FontFamily::new("DejaVu Sans"),
                FontWeight::NORMAL,
                FontStyle::Normal,
            )
            .expect("Latin face");
        let fallback = catalog
            .resolve(
                &FontFamily::new("Noto Sans SC"),
                FontWeight::NORMAL,
                FontStyle::Normal,
            )
            .expect("CJK face");
        assert!(catalog
            .resolve(
                &FontFamily::new("Noto Emoji"),
                FontWeight::NORMAL,
                FontStyle::Normal,
            )
            .is_none());
        assert_eq!(primary.data().as_ref(), test_fonts::LATIN);
        assert_eq!(fallback.data().as_ref(), test_fonts::CJK);
        assert_eq!(primary.face_index(), 0);
        assert_eq!(fallback.face_index(), 0);
        assert_ne!(primary.id(), fallback.id());

        let policy = context.policy();
        let resolver = FontResolver::new(catalog.as_ref(), &policy);
        let (resolved_primary, primary_source) = resolver
            .resolve_with_metadata(
                &FontFamily::new("DejaVu Sans"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontStretch::NORMAL,
            )
            .expect("resolved Latin metadata");
        assert_eq!(primary_source, FontSource::System);
        assert_eq!(resolved_primary.family().as_str(), "DejaVu Sans");
        assert_eq!(resolved_primary.face_id(), primary.id());
        let (resolved_fallback, fallback_source) = resolver
            .resolve_with_metadata(
                &FontFamily::new("Noto Sans SC"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontStretch::NORMAL,
            )
            .expect("resolved CJK metadata");
        assert_eq!(fallback_source, FontSource::System);
        assert_eq!(resolved_fallback.family().as_str(), "Noto Sans SC");
        assert_eq!(resolved_fallback.face_id(), fallback.id());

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
        assert_eq!(
            engine.face_slot(0).expect("primary face").id(),
            primary.id()
        );
        assert_eq!(
            engine.face_slot(1).expect("CJK fallback").id(),
            fallback.id()
        );
        assert_eq!(engine.face_for('A'), Some(0));
        assert_eq!(engine.face_for('中'), Some(1));

        let resolution = engine
            .resolve_cluster("中")
            .expect("CJK cluster resolution");
        assert_eq!(resolution.render_slot(), 1);
        assert_eq!(resolution.render_face(), fallback.id());
        let glyph = engine.glyph('中').expect("CJK glyph");
        assert!(glyph.width > 0 && glyph.height > 0);

        let fallback_engine = MyFontEngine::from_font_context(
            &context,
            &FontFamily::new("Missing Family"),
            FontWeight::NORMAL,
            FontStyle::Normal,
            16.0,
            cell,
        )
        .expect("policy fallback engine");
        assert_eq!(
            fallback_engine.face_slot(0).expect("policy fallback").id(),
            fallback.id()
        );
    }

    #[test]
    fn selected_refresh_empty_fails_closed_and_preserves_previous_catalog() {
        let latin = TempFontFile::new("latin", &test_fonts::latin());
        let faces = vec![face(
            latin.path(),
            0,
            "DejaVu Sans",
            FontWeight::NORMAL,
            FontStyle::Normal,
        )];
        let context = FontContext::new().expect("font context");
        let mut locator = LinuxFontLocator::new();
        let revision = locator
            .refresh_from_faces(&faces, &context)
            .expect("initial refresh");
        let published = context.catalog();
        let resource_count = locator.cached_resource_count();

        let error = locator.refresh_selected_from_faces(
            &faces,
            &[FontFamily::new("Missing Family")],
            &context,
        );

        assert!(matches!(error, Err(FontLocatorError::NoUsableFaces)));
        assert_eq!(context.revision(), revision);
        assert!(Arc::ptr_eq(&published, &context.catalog()));
        assert_eq!(locator.cached_resource_count(), resource_count);
    }
}
