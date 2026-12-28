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
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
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
    identity: FileIdentity,
}

/// 文件身份；Unix 上包含设备号、inode 与 ctime，用于发现同长度、同 mtime
/// 的替换。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
struct FileIdentity {
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(unix)]
    changed_seconds: i64,
    #[cfg(unix)]
    changed_nanoseconds: i64,
}

impl FileIdentity {
    fn from_metadata(metadata: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        {
            Self {
                device: metadata.dev(),
                inode: metadata.ino(),
                changed_seconds: metadata.ctime(),
                changed_nanoseconds: metadata.ctime_nsec(),
            }
        }
        #[cfg(not(unix))]
        {
            let _ = metadata;
            Self::default()
        }
    }
}

struct CachedResource {
    stamp: FileStamp,
    snapshot: Arc<FontResourceSnapshot>,
}

/// 一次系统字体环境快照的结构化签名。
///
/// 签名由路径、条目类型与文件/目录元数据（长度、mtime，以及 Unix 上的
/// dev/ino/ctime）组成，不读取字体内容，也不使用未经碰撞处理的短哈希：
/// 比较是逐条目的精确相等。任何字体或配置目录的增删/改名，以及已发现字体
/// 文件的元数据变化都会改变签名。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SystemFontSignature {
    entries: Vec<SignatureEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SignatureEntry {
    path: PathBuf,
    kind: SignatureKind,
    len: u64,
    modified: Option<SystemTime>,
    identity: FileIdentity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum SignatureKind {
    Missing,
    File,
    Directory,
    SymlinkFile,
    SymlinkDirectory,
    Other,
}

impl SystemFontSignature {
    /// 采集 `roots`（递归目录树）与 `files`（上次发现的字体文件）的元数据签名。
    ///
    /// 目录树记录每个目录与条目的路径/类型/长度/mtime/文件身份，因此即使
    /// 文件系统的目录 mtime 粒度较粗，新增或删除文件也会改变条目集合；
    /// `files` 额外覆盖字体发现层报告、但不在标准字体目录下的字体文件。
    pub(crate) fn capture(roots: &[PathBuf], files: &[PathBuf]) -> Self {
        let mut entries = Vec::new();
        let mut seen_roots = HashSet::new();
        for root in roots {
            if !seen_roots.insert(root.clone()) {
                continue;
            }
            collect_watched_tree(root, &mut entries, &mut Vec::new(), 0);
        }
        let mut seen_files = HashSet::new();
        for file in files {
            if !seen_files.insert(file.clone()) {
                continue;
            }
            entries.push(signature_entry_for_path(file).0);
        }
        entries.sort_by(|left, right| {
            left.path
                .cmp(&right.path)
                .then_with(|| left.kind.cmp(&right.kind))
        });
        entries.dedup();
        Self { entries }
    }

    #[cfg(test)]
    fn entry_count(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    fn contains_path(&self, path: &Path) -> bool {
        self.entries.iter().any(|entry| entry.path == path)
    }
}

/// 仅当系统字体签名与上次成功应用的不同时才执行 `rebuild`。
///
/// `rebuild` 失败时不会推进 `applied`，因此下一轮轮询会安全重试；成功时
/// `applied` 记录的是**重建发起前**观察到的签名，重建期间发生的新变化仍会在
/// 下一轮被发现并再次刷新。
pub(crate) fn refresh_if_signature_changed<T, E>(
    applied: &mut Option<SystemFontSignature>,
    current: SystemFontSignature,
    rebuild: impl FnOnce() -> Result<T, E>,
) -> Result<Option<T>, E> {
    if applied.as_ref() == Some(&current) {
        return Ok(None);
    }
    let rebuilt = rebuild()?;
    *applied = Some(current);
    Ok(Some(rebuilt))
}

/// Linux 系统字体定位器：按文件元数据缓存资源快照并构建/发布 `FontCatalog`。
///
/// 未变化的字体文件复用同一个 [`FontResourceSnapshot`]，因此重复刷新保持
/// [`FontResourceId`] 稳定；文件大小、mtime 或 Unix 文件身份
/// （dev/ino/ctime）变化时重新读取字节并产生新 ID。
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
            // 命名实例元数据损坏时只保留已经验证的默认 face；不让单个系统
            // 字体的可选实例表错误污染整个目录，也不提交任何载荷实例。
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

    /// 当前系统字体环境的结构化签名（Linux 热刷新探测用）。
    ///
    /// 除标准字体/配置目录树外，还纳入上次 `fontdb` 发现结果中的字体文件
    /// 元数据，覆盖发现层可能使用的额外目录。
    #[cfg(target_os = "linux")]
    pub(crate) fn system_font_signature(&self) -> SystemFontSignature {
        let files: Vec<PathBuf> = self
            .system_faces
            .as_ref()
            .map(|faces| faces.iter().map(|face| face.path.clone()).collect())
            .unwrap_or_default();
        SystemFontSignature::capture(&system_font_watch_roots(), &files)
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
        identity: FileIdentity::from_metadata(&metadata),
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

const MAX_WATCH_DEPTH: usize = 32;

fn collect_watched_tree(
    path: &Path,
    entries: &mut Vec<SignatureEntry>,
    ancestors: &mut Vec<PathBuf>,
    depth: usize,
) {
    let (entry, is_dir, canonical) = signature_entry_for_path(path);
    entries.push(entry);
    if !is_dir || depth >= MAX_WATCH_DEPTH {
        return;
    }
    let Some(canonical) = canonical else {
        return;
    };
    if ancestors.iter().any(|ancestor| ancestor == &canonical) {
        return;
    }
    let Ok(read_dir) = std::fs::read_dir(path) else {
        return;
    };
    let mut children: Vec<PathBuf> = read_dir
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .collect();
    children.sort();
    ancestors.push(canonical);
    for child in children {
        collect_watched_tree(&child, entries, ancestors, depth + 1);
    }
    ancestors.pop();
}

fn signature_entry_for_path(path: &Path) -> (SignatureEntry, bool, Option<PathBuf>) {
    let link_meta = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(_) => {
            return (
                SignatureEntry {
                    path: path.to_path_buf(),
                    kind: SignatureKind::Missing,
                    len: 0,
                    modified: None,
                    identity: FileIdentity::default(),
                },
                false,
                None,
            );
        }
    };
    let is_symlink = link_meta.file_type().is_symlink();
    let target_meta = std::fs::metadata(path).ok();
    let metadata = target_meta.as_ref().unwrap_or(&link_meta);
    let is_dir = metadata.is_dir();
    let kind = if is_symlink {
        if target_meta.is_none() {
            SignatureKind::Other
        } else if is_dir {
            SignatureKind::SymlinkDirectory
        } else {
            SignatureKind::SymlinkFile
        }
    } else if is_dir {
        SignatureKind::Directory
    } else if metadata.is_file() {
        SignatureKind::File
    } else {
        SignatureKind::Other
    };
    let canonical = if is_dir {
        std::fs::canonicalize(path).ok()
    } else {
        None
    };
    (
        SignatureEntry {
            path: path.to_path_buf(),
            kind,
            len: metadata.len(),
            modified: metadata.modified().ok(),
            identity: FileIdentity::from_metadata(metadata),
        },
        is_dir,
        canonical,
    )
}

#[cfg(target_os = "linux")]
fn system_font_watch_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let home = std::env::var_os("HOME").filter(|value| !value.is_empty());
    if let Some(data_home) = std::env::var_os("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
        roots.push(PathBuf::from(data_home).join("fonts"));
    }
    if let Some(home) = home.as_ref() {
        // `fontdb::Database::load_system_fonts` 在关闭 fontconfig feature 时
        // 无条件扫描 `~/.local/share/fonts` 与 `~/.fonts`；即使 XDG_DATA_HOME
        // 已设置，也不能省略前者。
        roots.push(
            PathBuf::from(home.as_os_str())
                .join(".local")
                .join("share")
                .join("fonts"),
        );
        roots.push(PathBuf::from(home.as_os_str()).join(".fonts"));
    }
    let mut data_dirs = Vec::new();
    if let Some(xdg_data_dirs) = std::env::var_os("XDG_DATA_DIRS").filter(|value| !value.is_empty())
    {
        for dir in std::env::split_paths(&xdg_data_dirs) {
            if !dir.as_os_str().is_empty() {
                data_dirs.push(dir);
            }
        }
    }
    for default_dir in ["/usr/local/share", "/usr/share"] {
        let dir = PathBuf::from(default_dir);
        if !data_dirs.contains(&dir) {
            data_dirs.push(dir);
        }
    }
    for dir in data_dirs {
        roots.push(dir.join("fonts"));
    }
    roots.push(PathBuf::from("/usr/share/X11/fonts"));
    if let Some(config_home) = std::env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty())
    {
        roots.push(PathBuf::from(config_home).join("fontconfig"));
    } else if let Some(home) = home.as_ref() {
        roots.push(
            PathBuf::from(home.as_os_str())
                .join(".config")
                .join("fontconfig"),
        );
    }
    if let Some(home) = home.as_ref() {
        roots.push(PathBuf::from(home.as_os_str()).join(".fonts.conf"));
    }
    roots.push(PathBuf::from("/etc/fonts"));
    roots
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

    struct TempFontDir {
        path: PathBuf,
    }

    impl TempFontDir {
        fn new(label: &str) -> Self {
            let seq = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "y901-x11-font-watch-{}-{}-{}",
                std::process::id(),
                seq,
                label
            ));
            std::fs::create_dir_all(&path).expect("create temp font dir");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempFontDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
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
    fn catalog_expands_variable_named_instances_and_resolves_weight_axes() {
        let variable = TempFontFile::new("variable", &test_fonts::variable());
        let faces = vec![face(
            variable.path(),
            0,
            "Noto Sans",
            FontWeight::NORMAL,
            FontStyle::Normal,
        )];
        let context = FontContext::new().expect("font context");
        let mut locator = LinuxFontLocator::new();
        locator
            .refresh_from_faces(&faces, &context)
            .expect("variable catalog");
        let catalog = context.catalog();

        assert_eq!(
            catalog.len(),
            10,
            "catalog must contain the default face plus nine named instances"
        );
        assert_eq!(
            catalog.face_table().len(),
            10,
            "every cataloged variable instance must have a unique face identity"
        );
        assert!(catalog.faces().any(|slot| slot.id().variation().is_empty()));
        let mut named_weights: Vec<u16> = catalog
            .faces()
            .filter_map(|slot| slot.variation_weight())
            .map(FontWeight::get)
            .collect();
        named_weights.sort_unstable();
        assert_eq!(
            named_weights,
            vec![100, 200, 300, 400, 500, 600, 700, 800, 900]
        );

        let family = FontFamily::new("Noto Sans");
        let policy = context.policy();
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
        assert!(regular.face_id().variation().is_empty());
        assert_eq!(thin.face_id().variation(), &thin_variation);
        assert_eq!(bold.face_id().variation(), &bold_variation);
        assert_eq!(thin.data().as_ref(), test_fonts::VARIABLE);
        assert_eq!(bold.data().as_ref(), test_fonts::VARIABLE);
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
        let thin_advance = thin_engine.glyph('H').expect("Thin H glyph").advance;
        let bold_advance = bold_engine.glyph('H').expect("Bold H glyph").advance;
        assert!(
            thin_advance < bold_advance,
            "weight-driven named-instance selection must rasterize distinct HVAR advances \
             (thin={thin_advance}, bold={bold_advance})"
        );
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

    #[cfg(unix)]
    #[test]
    fn same_length_replacement_with_restored_mtime_invalidates_identity() {
        let font = TempFontFile::new("same-stamp", &test_fonts::latin());
        let before = file_stamp(font.path()).expect("initial file stamp");
        let original_mtime = std::fs::metadata(font.path())
            .and_then(|metadata| metadata.modified())
            .expect("initial modified time");
        let files = vec![font.path().to_path_buf()];
        let initial_signature = SystemFontSignature::capture(&[], &files);
        let faces = vec![face(
            font.path(),
            0,
            "DejaVu Sans",
            FontWeight::NORMAL,
            FontStyle::Normal,
        )];
        let context = FontContext::new().expect("font context");
        let mut locator = LinuxFontLocator::new();
        locator
            .refresh_from_faces(&faces, &context)
            .expect("initial refresh");
        let initial_id = context
            .catalog()
            .faces()
            .next()
            .expect("initial face")
            .id()
            .resource();

        // 文件时间戳可能只有毫秒/秒级粒度；先跨过一个 tick，确保替换后的
        // ctime 可以与初始 ctime 区分，再验证同长度、同 mtime 的替换。
        std::thread::sleep(Duration::from_millis(1_200));
        let mut replacement = test_fonts::latin_mono();
        replacement.resize(test_fonts::latin().len(), 0);
        std::fs::write(font.path(), &replacement).expect("replace same-length font bytes");
        std::fs::OpenOptions::new()
            .write(true)
            .open(font.path())
            .and_then(|file| file.set_modified(original_mtime))
            .expect("restore modified time");

        let after = file_stamp(font.path()).expect("replacement file stamp");
        assert_eq!(before.len, after.len);
        assert_eq!(
            before.modified, after.modified,
            "test setup must restore the original mtime"
        );
        assert_ne!(
            before, after,
            "identity metadata must detect same-length same-mtime replacement"
        );
        assert_ne!(
            SystemFontSignature::capture(&[], &files),
            initial_signature,
            "system signature must not accept stale bytes"
        );

        locator
            .refresh_from_faces(&faces, &context)
            .expect("refresh after replacement");
        let refreshed = context.catalog();
        let refreshed_face = refreshed.faces().next().expect("refreshed face");
        assert_ne!(
            refreshed_face.id().resource(),
            initial_id,
            "reloaded bytes must allocate a new resource identity"
        );
        assert_eq!(refreshed_face.data().as_ref(), replacement.as_slice());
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

    #[test]
    fn signature_detects_added_removed_and_modified_font_files() {
        let dir = TempFontDir::new("signature");
        let first = dir.path().join("first.ttf");
        std::fs::write(&first, test_fonts::latin()).expect("write first font");
        let roots = vec![dir.path().to_path_buf()];
        let files = vec![first.clone()];

        let initial = SystemFontSignature::capture(&roots, &files);
        let repeated = SystemFontSignature::capture(&roots, &files);
        assert_eq!(
            initial, repeated,
            "unchanged directory tree must produce an identical signature"
        );
        assert!(initial.contains_path(&first));
        assert!(
            initial.entry_count() >= 2,
            "root directory and font file must both be tracked"
        );

        let added = dir.path().join("added.ttf");
        std::fs::write(&added, test_fonts::cjk()).expect("write added font");
        let after_add = SystemFontSignature::capture(&roots, &files);
        assert_ne!(
            after_add, initial,
            "adding a font file must change the signature"
        );
        assert!(after_add.contains_path(&added));

        let nested = dir.path().join("nested");
        std::fs::create_dir(&nested).expect("create nested dir");
        std::fs::write(nested.join("deep.ttf"), test_fonts::emoji()).expect("write nested font");
        let after_nested = SystemFontSignature::capture(&roots, &files);
        assert_ne!(
            after_nested, after_add,
            "adding a font in a nested directory must change the signature"
        );

        let bumped = SystemTime::now() + Duration::from_secs(30);
        {
            let file = std::fs::OpenOptions::new()
                .write(true)
                .open(&first)
                .expect("open first font");
            file.set_modified(bumped).expect("bump first font mtime");
        }
        let after_metadata = SystemFontSignature::capture(&roots, &files);
        assert_ne!(
            after_metadata, after_nested,
            "font file metadata change must change the signature"
        );

        std::fs::remove_file(&added).expect("remove added font");
        let after_remove = SystemFontSignature::capture(&roots, &files);
        assert_ne!(
            after_remove, after_metadata,
            "removing a font file must change the signature"
        );
        assert!(!after_remove.contains_path(&added));
    }

    #[test]
    fn signature_detects_root_creation_and_outside_discovered_files() {
        let dir = TempFontDir::new("root-created");
        let missing_root = dir.path().join("fonts");
        let before = SystemFontSignature::capture(std::slice::from_ref(&missing_root), &[]);
        std::fs::create_dir(&missing_root).expect("create watched root");
        let after = SystemFontSignature::capture(std::slice::from_ref(&missing_root), &[]);
        assert_ne!(
            before, after,
            "creating a previously missing font root must change the signature"
        );

        let outside = TempFontFile::new("outside", &test_fonts::latin());
        let discovered = SystemFontSignature::capture(&[], std::slice::from_ref(&outside.path));
        assert!(discovered.contains_path(&outside.path));
        let bumped = SystemTime::now() + Duration::from_secs(30);
        {
            let file = std::fs::OpenOptions::new()
                .write(true)
                .open(&outside.path)
                .expect("open outside font");
            file.set_modified(bumped).expect("bump outside font mtime");
        }
        let changed = SystemFontSignature::capture(&[], std::slice::from_ref(&outside.path));
        assert_ne!(
            changed, discovered,
            "discovered font metadata outside watched roots must be tracked"
        );
    }

    #[test]
    fn unchanged_signature_skips_rebuild_and_failure_keeps_retrying() {
        let dir = TempFontDir::new("refresh-gate");
        let font = dir.path().join("font.ttf");
        std::fs::write(&font, test_fonts::latin()).expect("write font");
        let roots = vec![dir.path().to_path_buf()];
        let files = vec![font.clone()];
        let initial = SystemFontSignature::capture(&roots, &files);
        let mut applied = None;
        let mut rebuilds = 0usize;

        let built: Result<Option<u32>, &str> =
            refresh_if_signature_changed(&mut applied, initial.clone(), || {
                rebuilds += 1;
                Ok(1)
            });
        assert_eq!(built, Ok(Some(1)));
        assert_eq!(rebuilds, 1);
        assert_eq!(applied.as_ref(), Some(&initial));

        let skipped: Result<Option<u32>, &str> =
            refresh_if_signature_changed(&mut applied, initial.clone(), || {
                rebuilds += 1;
                Ok(2)
            });
        assert_eq!(skipped, Ok(None), "unchanged signature must skip rebuild");
        assert_eq!(rebuilds, 1);

        std::fs::write(&font, test_fonts::cjk()).expect("replace font");
        let bumped = SystemTime::now() + Duration::from_secs(30);
        {
            let file = std::fs::OpenOptions::new()
                .write(true)
                .open(&font)
                .expect("open replaced font");
            file.set_modified(bumped).expect("bump replaced font mtime");
        }
        let changed = SystemFontSignature::capture(&roots, &files);
        assert_ne!(changed, initial);

        let failed: Result<Option<u32>, &str> =
            refresh_if_signature_changed(&mut applied, changed.clone(), || {
                rebuilds += 1;
                Err("scan failed")
            });
        assert_eq!(failed, Err("scan failed"));
        assert_eq!(rebuilds, 2);
        assert_eq!(
            applied.as_ref(),
            Some(&initial),
            "failed rebuild must not advance the applied signature"
        );

        let retried: Result<Option<u32>, &str> =
            refresh_if_signature_changed(&mut applied, changed.clone(), || {
                rebuilds += 1;
                Ok(3)
            });
        assert_eq!(retried, Ok(Some(3)));
        assert_eq!(rebuilds, 3);
        assert_eq!(applied.as_ref(), Some(&changed));

        let stable: Result<Option<u32>, &str> =
            refresh_if_signature_changed(&mut applied, changed, || {
                rebuilds += 1;
                Ok(4)
            });
        assert_eq!(stable, Ok(None));
        assert_eq!(rebuilds, 3);
    }

    #[test]
    fn rescan_rebuild_updates_catalog_revision_and_face_chain() {
        let latin = TempFontFile::new("rebuild-latin", &test_fonts::latin());
        let cjk = TempFontFile::new("rebuild-cjk", &test_fonts::cjk());
        let initial_faces = vec![face(
            latin.path(),
            0,
            "DejaVu Sans",
            FontWeight::NORMAL,
            FontStyle::Normal,
        )];
        let installed_faces = vec![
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
        ];
        let policy =
            y901_ui::FontPolicy::with_fallback(y901_ui::FontFallback::new([FontFamily::new(
                "Noto Sans SC",
            )]));
        let selected = [
            FontFamily::new("DejaVu Sans"),
            FontFamily::new("Noto Sans SC"),
        ];
        let mut locator = LinuxFontLocator::new();

        let old_context = FontContext::with_policy(policy.clone()).expect("old context");
        locator
            .refresh_selected_from_faces(&initial_faces, &selected, &old_context)
            .expect("initial catalog");
        let old_revision = old_context.revision();
        let old_primary = old_context
            .catalog()
            .resolve(
                &FontFamily::new("DejaVu Sans"),
                FontWeight::NORMAL,
                FontStyle::Normal,
            )
            .expect("old primary");
        let old_primary_resource = old_primary.id().resource();
        let (cw, ch) = y901_render::cell_metrics_for(16.0);
        let cell = y901_ui::Size::new(cw, ch);
        let old_engine = MyFontEngine::from_font_context(
            &old_context,
            &FontFamily::new("DejaVu Sans"),
            FontWeight::NORMAL,
            FontStyle::Normal,
            16.0,
            cell,
        )
        .expect("old engine");
        assert_eq!(old_engine.fallback_count(), 0);
        assert_eq!(old_engine.face_for('中'), None);

        let updated_revision = locator
            .refresh_selected_from_faces(&installed_faces, &selected, &old_context)
            .expect("updated catalog");
        assert_ne!(
            updated_revision, old_revision,
            "publishing a changed catalog into the same context must bump revision"
        );
        assert_eq!(old_context.catalog().len(), 2);

        let new_context = FontContext::with_policy(policy).expect("new context");
        locator
            .refresh_selected_from_faces(&installed_faces, &selected, &new_context)
            .expect("rebuilt catalog");
        assert_ne!(new_context.identity(), old_context.identity());
        assert_ne!(new_context.generation(), old_context.generation());
        assert!(new_context.revision() > FontContextRevision::INITIAL);

        let new_catalog = new_context.catalog();
        assert_eq!(new_catalog.len(), 2);
        let new_primary = new_catalog
            .resolve(
                &FontFamily::new("DejaVu Sans"),
                FontWeight::NORMAL,
                FontStyle::Normal,
            )
            .expect("new primary");
        let new_fallback = new_catalog
            .resolve(
                &FontFamily::new("Noto Sans SC"),
                FontWeight::NORMAL,
                FontStyle::Normal,
            )
            .expect("new fallback");
        assert_eq!(new_primary.id().context(), new_context.identity());
        assert_eq!(
            new_primary.id().resource(),
            old_primary_resource,
            "unchanged font files must keep their resource identity across rebuilds"
        );
        assert_eq!(new_fallback.face_index(), 0);
        assert_eq!(new_fallback.data().as_ref(), test_fonts::CJK);

        let new_engine = MyFontEngine::from_font_context(
            &new_context,
            &FontFamily::new("DejaVu Sans"),
            FontWeight::NORMAL,
            FontStyle::Normal,
            16.0,
            cell,
        )
        .expect("new engine");
        assert_eq!(new_engine.font_context_identity(), new_context.identity());
        assert_eq!(new_engine.fallback_count(), 1);
        assert_eq!(
            new_engine
                .face_slot(0)
                .expect("primary slot")
                .id()
                .context(),
            new_context.identity()
        );
        assert_eq!(
            new_engine
                .face_slot(1)
                .expect("fallback slot")
                .data()
                .as_ref(),
            test_fonts::CJK
        );
        assert_eq!(new_engine.face_for('中'), Some(1));
    }
}
