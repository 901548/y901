//! WASM 显式字体适配器（P2.4）。
//!
//! 适配器只接受调用方显式提供的字体 bytes：不枚举系统字体、不访问网络、
//! 不依赖浏览器 `FontFace` 或 CSS 字体匹配。它负责：
//!
//! - 显式字体 bytes 与可选 collection face index；
//! - [`FontResourceSnapshot`] / `FontResourceId` 身份复用（相同字节共享同一资源，
//!   同一资源的多个 face 共享资源 ID、只以 `face_index` 区分）；
//! - primary / fallback 注册、替换、注销、清空生命周期；
//! - 构建 [`FontCatalog`] 与 [`MyFontEngine`]，并以单次 `FontContextRevision`
//!   原子提交到 [`SoftBackend`]（无变化的重复注册不递增 revision）。

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use y901_render::backend_font::{
    FaceSlot, FaceSlotError, FontCatalog, FontCatalogError, FontContextError, FontContextIdentity,
    FontContextRevision, FontContextSnapshot, FontResourceSnapshot, FontSource, ResolvedFaceId,
    VariationKey,
};
use y901_render::font_engine::MyFontEngine;
use y901_render::soft::SoftBackend;
use y901_render::FontEngine;
use y901_ui::{FontFamily, FontStyle, FontWeight, Size};

use crate::font_engine::WasmFontEngine;

/// 显式字体注册项句柄；进程内单调递增，从不复用。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FontRegistrationId(u32);

impl FontRegistrationId {
    /// 原始非零编号（供 JS 边界传递）。
    pub const fn get(self) -> u32 {
        self.0
    }

    /// 从非零编号恢复句柄。
    pub const fn from_raw(value: u32) -> Option<Self> {
        if value == 0 {
            None
        } else {
            Some(Self(value))
        }
    }
}

/// 字体在引擎链中的角色。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FontRole {
    /// 主字体 face；同一时刻最多一个，注册/替换新的 primary 会替换旧的 primary。
    Primary,
    /// 回退字体 face；按注册顺序（句柄升序）追加到回退链。
    Fallback,
}

/// 一次显式字体注册的完整元数据。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontRegistrationSpec {
    /// 字体族名（进入 catalog，供 `FontResolver` 匹配）。
    pub family: FontFamily,
    /// 字重。
    pub weight: FontWeight,
    /// 字形样式。
    pub style: FontStyle,
    /// 在引擎链中的角色。
    pub role: FontRole,
    /// 可选 collection face index；`None` 表示 face 0。
    pub face_index: Option<u32>,
}

impl FontRegistrationSpec {
    /// 构造 primary 注册规格。
    pub fn primary(
        family: FontFamily,
        weight: FontWeight,
        style: FontStyle,
        face_index: Option<u32>,
    ) -> Self {
        Self {
            family,
            weight,
            style,
            role: FontRole::Primary,
            face_index,
        }
    }

    /// 构造 fallback 注册规格。
    pub fn fallback(
        family: FontFamily,
        weight: FontWeight,
        style: FontStyle,
        face_index: Option<u32>,
    ) -> Self {
        Self {
            family,
            weight,
            style,
            role: FontRole::Fallback,
            face_index,
        }
    }

    /// 旧 `y901_font_loaded` JS 入口的默认 primary 规格。
    pub fn legacy_primary(face_index: Option<u32>) -> Self {
        Self::primary(
            FontFamily::new("sans-serif"),
            FontWeight::NORMAL,
            FontStyle::Normal,
            face_index,
        )
    }

    /// 旧 `y901_font_fallback_loaded` JS 入口的默认 fallback 规格。
    pub fn legacy_fallback(face_index: Option<u32>) -> Self {
        Self::fallback(
            FontFamily::new("sans-serif"),
            FontWeight::NORMAL,
            FontStyle::Normal,
            face_index,
        )
    }
}

/// 显式字体注册/提交错误。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FontRegistryError {
    /// 字体字节损坏或无法解析。
    InvalidFontData(String),
    /// 请求的 collection face index 不存在。
    InvalidFaceIndex {
        /// 请求的 face index。
        face_index: u32,
        /// 容器声明的 face 数量；`None` 表示不是 collection。
        face_count: Option<u32>,
    },
    /// 字体不是 variable font，或因解析器限制无法应用 variation。
    VariationUnsupported,
    /// variation 键包含该 face 未声明的轴。
    UnknownVariationAxis([u8; 4]),
    /// variation 轴值超出 `fvar` 声明的 `[min, max]` 范围。
    VariationOutOfRange {
        /// 轴 tag。
        axis: [u8; 4],
        /// 请求值的 `f32` 位模式（保持 `Eq` 稳定比较）。
        value_bits: u32,
        /// `fvar` 最小允许值的 `f32` 位模式。
        min_bits: u32,
        /// `fvar` 最大允许值的 `f32` 位模式。
        max_bits: u32,
    },
    /// face 不属于注册表绑定的字体上下文。
    ContextMismatch,
    /// 字体上下文/资源身份操作失败。
    Context(FontContextError),
    /// catalog builder 拒绝该 face。
    Catalog(FontCatalogError),
    /// 字体引擎构建或重新绑定失败。
    Engine(String),
    /// 注册句柄不存在。
    UnknownRegistration(FontRegistrationId),
    /// 注册句柄空间耗尽。
    RegistrationIdExhausted,
    /// 目标 [`SoftBackend`] 的字体上下文与注册表不一致。
    SoftContextMismatch,
}

impl fmt::Display for FontRegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidFontData(message) => write!(f, "invalid font data: {message}"),
            Self::InvalidFaceIndex {
                face_index,
                face_count,
            } => match face_count {
                Some(count) => write!(
                    f,
                    "font face index {face_index} is out of range for a collection with {count} faces"
                ),
                None => write!(
                    f,
                    "font face index {face_index} requires a font collection"
                ),
            },
            Self::VariationUnsupported => {
                f.write_str("font face variation coordinates are unsupported")
            }
            Self::UnknownVariationAxis(axis) => {
                write!(
                    f,
                    "font face has no variation axis '{}'",
                    variation_axis_label(axis)
                )
            }
            Self::VariationOutOfRange {
                axis,
                value_bits,
                min_bits,
                max_bits,
            } => write!(
                f,
                "variation axis '{}' value {} is outside [{}, {}]",
                variation_axis_label(axis),
                f32::from_bits(*value_bits),
                f32::from_bits(*min_bits),
                f32::from_bits(*max_bits)
            ),
            Self::ContextMismatch => f.write_str("font face belongs to another context"),
            Self::Context(error) => write!(f, "font context error: {error}"),
            Self::Catalog(error) => write!(f, "font catalog error: {error}"),
            Self::Engine(message) => write!(f, "font engine error: {message}"),
            Self::UnknownRegistration(id) => {
                write!(f, "font registration {} does not exist", id.get())
            }
            Self::RegistrationIdExhausted => f.write_str("font registration id space exhausted"),
            Self::SoftContextMismatch => {
                f.write_str("backend font context does not match the explicit font registry")
            }
        }
    }
}

impl std::error::Error for FontRegistryError {}

fn variation_axis_label(tag: &[u8; 4]) -> String {
    if tag
        .iter()
        .all(|byte| byte.is_ascii_graphic() || *byte == b' ')
    {
        String::from_utf8_lossy(tag).into_owned()
    } else {
        format!("{tag:02X?}")
    }
}

impl From<FaceSlotError> for FontRegistryError {
    fn from(value: FaceSlotError) -> Self {
        match value {
            FaceSlotError::InvalidData(message) => Self::InvalidFontData(message),
            FaceSlotError::InvalidFaceIndex {
                face_index,
                face_count,
            } => Self::InvalidFaceIndex {
                face_index,
                face_count,
            },
            FaceSlotError::VariationUnsupported => Self::VariationUnsupported,
            FaceSlotError::UnknownVariationAxis(axis) => Self::UnknownVariationAxis(axis),
            FaceSlotError::VariationOutOfRange {
                axis,
                value_bits,
                min_bits,
                max_bits,
            } => Self::VariationOutOfRange {
                axis,
                value_bits,
                min_bits,
                max_bits,
            },
            FaceSlotError::ContextMismatch => Self::ContextMismatch,
            FaceSlotError::FaceChainExhausted => Self::Engine(value.to_string()),
            FaceSlotError::Resource(error) => Self::Context(error),
        }
    }
}

impl From<FontContextError> for FontRegistryError {
    fn from(value: FontContextError) -> Self {
        Self::Context(value)
    }
}

impl From<FontCatalogError> for FontRegistryError {
    fn from(value: FontCatalogError) -> Self {
        Self::Catalog(value)
    }
}

struct RegisteredFace {
    spec: FontRegistrationSpec,
    resource: Arc<FontResourceSnapshot>,
    slot: Arc<FaceSlot>,
}

/// 显式字体注册表：管理显式 bytes 生命周期并同步到 [`SoftBackend`]。
pub struct ExplicitFontRegistry {
    context: FontContextIdentity,
    entries: BTreeMap<FontRegistrationId, RegisteredFace>,
    next_id: u32,
    published_catalog: FontCatalog,
    published_chain: Vec<ResolvedFaceId>,
    published_has_primary: bool,
}

impl ExplicitFontRegistry {
    /// 创建绑定到指定字体上下文的空注册表。
    ///
    /// 注册表初始与一个空 catalog + 占位引擎的后端状态一致。
    pub fn new(context: FontContextIdentity) -> Self {
        Self {
            context,
            entries: BTreeMap::new(),
            next_id: 1,
            published_catalog: FontCatalog::empty(context),
            published_chain: Vec::new(),
            published_has_primary: false,
        }
    }

    /// 绑定到的字体上下文身份。
    pub fn context(&self) -> FontContextIdentity {
        self.context
    }

    /// 当前注册项数量。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否没有任何注册项。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 显式注册一个 face；成功返回新的注册句柄。
    ///
    /// 相同字节复用同一个 [`FontResourceSnapshot`]（因此共享 `FontResourceId`），
    /// 不同 `face_index` 可共享资源而以 `ResolvedFaceId.face_index` 区分。
    /// 注册 `Primary` 会移除旧的 primary；注册结果只在下一次 [`Self::sync_to`]
    /// 时发布到后端。
    pub fn register(
        &mut self,
        spec: FontRegistrationSpec,
        bytes: Vec<u8>,
    ) -> Result<FontRegistrationId, FontRegistryError> {
        self.register_with_variation(spec, bytes, VariationKey::empty())
    }

    /// 显式注册一个带 OpenType variation 实例的 face。
    ///
    /// 空 variation 与 [`Self::register`] 等价。非空 variation 必须全部落在
    /// 字体 `fvar` 声明的轴与范围内；非法轴/越界值 fail closed，不修改注册表。
    pub fn register_with_variation(
        &mut self,
        spec: FontRegistrationSpec,
        bytes: Vec<u8>,
        variation: VariationKey,
    ) -> Result<FontRegistrationId, FontRegistryError> {
        let face = self.build_face(&spec, bytes, variation)?;
        let id = self.allocate_id()?;
        if spec.role == FontRole::Primary {
            self.entries
                .retain(|_, existing| existing.spec.role != FontRole::Primary);
        }
        self.entries.insert(id, face);
        Ok(id)
    }

    /// 替换已有注册项的 bytes 与元数据。
    ///
    /// 返回 `Ok(false)` 表示候选与现有注册完全一致（无资源分配、无需提交）。
    /// 字节未变化时复用现有 `FontResourceId`；字节变化时分配新资源身份。
    pub fn replace(
        &mut self,
        id: FontRegistrationId,
        spec: FontRegistrationSpec,
        bytes: Vec<u8>,
    ) -> Result<bool, FontRegistryError> {
        self.replace_with_variation(id, spec, bytes, VariationKey::empty())
    }

    /// 替换已有注册项的 bytes、元数据与 variation 实例。
    ///
    /// 只有 bytes、元数据与 variation 全部一致时才返回 `Ok(false)`。
    /// bytes 未变化时复用现有 `FontResourceId`；仅 variation 变化也会分配新的
    /// `ResolvedFaceId` 并触发一次后端 revision。
    pub fn replace_with_variation(
        &mut self,
        id: FontRegistrationId,
        spec: FontRegistrationSpec,
        bytes: Vec<u8>,
        variation: VariationKey,
    ) -> Result<bool, FontRegistryError> {
        let existing = self
            .entries
            .get(&id)
            .ok_or(FontRegistryError::UnknownRegistration(id))?;
        if existing.spec == spec
            && existing.resource.data().as_ref() == bytes.as_slice()
            && existing.slot.id().variation() == &variation
        {
            return Ok(false);
        }

        let candidate = self.build_face(&spec, bytes, variation)?;
        if spec.role == FontRole::Primary {
            self.entries
                .retain(|other, existing| *other == id || existing.spec.role != FontRole::Primary);
        }
        self.entries.insert(id, candidate);
        Ok(true)
    }

    /// 注销一个注册项；句柄不存在时返回 `Ok(false)`（无变化）。
    pub fn unregister(&mut self, id: FontRegistrationId) -> Result<bool, FontRegistryError> {
        Ok(self.entries.remove(&id).is_some())
    }

    /// 清空全部注册项；本来为空时返回 `false`。
    pub fn clear(&mut self) -> bool {
        if self.entries.is_empty() {
            return false;
        }
        self.entries.clear();
        true
    }

    /// 旧 `y901_font_loaded` 兼容入口：安装/替换唯一 primary（默认元数据）。
    ///
    /// 相同 bytes 与 face index 的重复调用返回 `Ok(false)`（无变化）。
    pub fn set_primary(
        &mut self,
        bytes: Vec<u8>,
        face_index: Option<u32>,
    ) -> Result<bool, FontRegistryError> {
        self.set_primary_with_variation(bytes, face_index, VariationKey::empty())
    }

    /// 旧 primary 入口的 variation 版本；语义与 [`Self::set_primary`] 一致。
    pub fn set_primary_with_variation(
        &mut self,
        bytes: Vec<u8>,
        face_index: Option<u32>,
        variation: VariationKey,
    ) -> Result<bool, FontRegistryError> {
        let spec = FontRegistrationSpec::legacy_primary(face_index);
        if let Some((id, existing)) = self
            .entries
            .iter()
            .find(|(_, existing)| existing.spec.role == FontRole::Primary)
            .map(|(id, existing)| (*id, existing.spec.clone()))
        {
            if existing == spec && self.matches_bytes_face(id, &bytes, face_index, &variation) {
                return Ok(false);
            }
            return self.replace_with_variation(id, spec, bytes, variation);
        }
        self.register_with_variation(spec, bytes, variation)?;
        Ok(true)
    }

    /// 旧 `y901_font_fallback_loaded` 兼容入口：按注册顺序追加 fallback。
    ///
    /// 相同 bytes + face index 已在任意注册项中时返回 `Ok(false)`（去重）。
    pub fn add_fallback(
        &mut self,
        bytes: Vec<u8>,
        face_index: Option<u32>,
    ) -> Result<bool, FontRegistryError> {
        self.add_fallback_with_variation(bytes, face_index, VariationKey::empty())
    }

    /// 旧 fallback 入口的 variation 版本；重复判定同时包含 bytes、face index
    /// 与 variation。
    pub fn add_fallback_with_variation(
        &mut self,
        bytes: Vec<u8>,
        face_index: Option<u32>,
        variation: VariationKey,
    ) -> Result<bool, FontRegistryError> {
        let resolved_index = face_index.unwrap_or(0);
        let duplicate = self.entries.values().any(|existing| {
            existing.slot.face_index() == resolved_index
                && existing.resource.data().as_ref() == bytes.as_slice()
                && existing.slot.id().variation() == &variation
        });
        if duplicate {
            return Ok(false);
        }
        self.register_with_variation(
            FontRegistrationSpec::legacy_fallback(face_index),
            bytes,
            variation,
        )?;
        Ok(true)
    }

    /// 把当前注册状态同步到 `soft`。
    ///
    /// - 未注册 primary 时不发布任何 catalog/engine 变化（与旧“先缓存回退字体，
    ///   等主字体到达”的行为一致）。
    /// - catalog 或引擎链实际变化时递增 `FontContextRevision` 恰好一次；
    ///   无变化时返回当前 revision 且不动后端。
    /// - catalog 发布失败或引擎构建失败时保持旧 catalog、旧引擎与旧 revision。
    pub fn sync_to(
        &mut self,
        soft: &mut SoftBackend,
        size_px: f32,
        cell: Size,
    ) -> Result<FontContextRevision, FontRegistryError> {
        if soft.font_context().identity() != self.context {
            return Err(FontRegistryError::SoftContextMismatch);
        }

        let has_primary = self.primary_entry().is_some();
        let candidate_catalog = self.build_catalog()?;
        let candidate_chain = self.candidate_chain();
        let catalog_changed = candidate_catalog != self.published_catalog;
        let chain_changed = candidate_chain != self.published_chain;
        let presence_changed = has_primary != self.published_has_primary;
        if !catalog_changed && !chain_changed && !presence_changed {
            return Ok(soft.font_context().revision());
        }

        let candidate_snapshot = soft
            .font_context()
            .preview_catalog_replacement(candidate_catalog.clone())
            .map_err(FontRegistryError::from)?;
        let (mut engine, engine_cell) = self.build_engine(candidate_snapshot, size_px, cell)?;
        // 先验证引擎能绑定到目标上下文，再发布任何上下文变化，保证失败时零副作用。
        engine
            .rebind_font_context(self.context)
            .map_err(FontRegistryError::from)?;

        let before = soft.font_context().revision();
        let after = soft
            .font_context()
            .replace_catalog(candidate_catalog.clone())
            .map_err(FontRegistryError::Context)?;
        let revision = if after == before && (chain_changed || presence_changed) {
            soft.font_context()
                .bump_revision()
                .map_err(FontRegistryError::Context)?
        } else {
            after
        };
        // catalog-only changes (for example family/weight metadata) still need a
        // fresh snapshot in the live engine so styled requests observe the update.
        let install_result = if chain_changed || presence_changed {
            soft.install_font_engine(engine, engine_cell)
        } else {
            soft.install_font_engine_snapshot(engine, engine_cell)
        };
        install_result.map_err(FontRegistryError::from)?;

        self.published_catalog = candidate_catalog;
        self.published_chain = candidate_chain;
        self.published_has_primary = has_primary;
        Ok(revision)
    }

    fn allocate_id(&mut self) -> Result<FontRegistrationId, FontRegistryError> {
        let id = self.next_id;
        if id == 0 {
            return Err(FontRegistryError::RegistrationIdExhausted);
        }
        self.next_id = id.wrapping_add(1);
        Ok(FontRegistrationId(id))
    }

    fn build_face(
        &self,
        spec: &FontRegistrationSpec,
        bytes: Vec<u8>,
        variation: VariationKey,
    ) -> Result<RegisteredFace, FontRegistryError> {
        let resource = self.snapshot_for_bytes(bytes)?;
        let slot = Arc::new(FaceSlot::from_resource(
            self.context,
            Arc::clone(&resource),
            spec.face_index.unwrap_or(0),
            variation,
        )?);
        Ok(RegisteredFace {
            spec: spec.clone(),
            resource,
            slot,
        })
    }

    fn snapshot_for_bytes(
        &self,
        bytes: Vec<u8>,
    ) -> Result<Arc<FontResourceSnapshot>, FontRegistryError> {
        if let Some(existing) = self
            .entries
            .values()
            .find(|existing| existing.resource.data().as_ref() == bytes.as_slice())
        {
            return Ok(Arc::clone(&existing.resource));
        }
        Ok(Arc::new(FontResourceSnapshot::from_bytes(bytes)?))
    }

    fn matches_bytes_face(
        &self,
        id: FontRegistrationId,
        bytes: &[u8],
        face_index: Option<u32>,
        variation: &VariationKey,
    ) -> bool {
        self.entries.get(&id).is_some_and(|existing| {
            existing.slot.face_index() == face_index.unwrap_or(0)
                && existing.slot.id().variation() == variation
                && existing.resource.data().as_ref() == bytes
        })
    }

    fn primary_entry(&self) -> Option<(&FontRegistrationId, &RegisteredFace)> {
        self.entries
            .iter()
            .find(|(_, face)| face.spec.role == FontRole::Primary)
    }

    fn fallback_entries(&self) -> impl Iterator<Item = (&FontRegistrationId, &RegisteredFace)> {
        self.entries
            .iter()
            .filter(|(_, face)| face.spec.role == FontRole::Fallback)
    }

    fn build_catalog(&self) -> Result<FontCatalog, FontRegistryError> {
        if self.primary_entry().is_none() {
            return Ok(FontCatalog::empty(self.context));
        }
        let mut builder = FontCatalog::builder(self.context);
        for face in self.entries.values() {
            builder.add_face_with_metadata(
                face.spec.family.clone(),
                face.spec.weight,
                face.spec.style,
                FontSource::ExplicitBytes,
                Arc::clone(&face.slot),
            )?;
        }
        Ok(builder.build())
    }

    fn candidate_chain(&self) -> Vec<ResolvedFaceId> {
        let mut chain = Vec::new();
        if let Some((_, primary)) = self.primary_entry() {
            chain.push(primary.slot.id().clone());
            chain.extend(
                self.fallback_entries()
                    .map(|(_, fallback)| fallback.slot.id().clone()),
            );
        }
        chain
    }

    fn build_engine(
        &self,
        snapshot: FontContextSnapshot,
        size_px: f32,
        cell: Size,
    ) -> Result<(Box<dyn FontEngine>, Size), FontRegistryError> {
        let context = snapshot.catalog().context();
        let Some((_, primary)) = self.primary_entry() else {
            return Ok((Box::new(WasmFontEngine::new()), cell));
        };
        build_engine_from_faces(
            context,
            snapshot,
            std::iter::once(&primary.slot).chain(self.fallback_entries().map(|(_, f)| &f.slot)),
            size_px,
            cell,
        )
        .map_err(FontRegistryError::from)
    }
}

/// 按有序 face 链构造引擎；首个 face 为主面，其余按顺序成为回退面。
///
/// 只使用调用方给出的已验证 [`FaceSlot`]，不重新解析字节，也不重新选择字体族：
/// DPR 变化时后端会用 `SoftBackend::font_context().catalog()` 的同一批 face
/// 重建引擎，因此资源身份、collection face index 与回退顺序都保持不变。
fn build_engine_from_faces<'a>(
    context: FontContextIdentity,
    snapshot: FontContextSnapshot,
    mut faces: impl Iterator<Item = &'a Arc<FaceSlot>>,
    size_px: f32,
    cell: Size,
) -> Result<(Box<dyn FontEngine>, Size), FaceSlotError> {
    let Some(primary) = faces.next() else {
        return Ok((Box::new(WasmFontEngine::with_physical_size(size_px)), cell));
    };
    if primary.id().context() != context {
        return Err(FaceSlotError::ContextMismatch);
    }
    let mut engine =
        MyFontEngine::from_face_slot_with_snapshot(Arc::clone(primary), snapshot, size_px, cell)
            .map_err(FaceSlotError::InvalidData)?;
    for face in faces {
        engine.push_face_slot(Arc::clone(face))?;
    }
    let cell = Size::new(engine.cell_width(), engine.cell_height());
    Ok((Box::new(engine), cell))
}

/// 按新的 DPR 重建当前后端已发布的字体链。
///
/// `logical_size_px` 是未乘 DPR 的基准字号。占位引擎（尚未加载任何显式字体）
/// 与真实引擎都从同一个物理字号推出 cell，因此 HiDPI 下布局、命中测试与
/// 占位行高保持一致。
///
/// 重建顺序**取自当前引擎自身的 face 链**，再按精确 `ResolvedFaceId` 回查
/// catalog：catalog 按注册顺序排列，主字体不一定在第一位；直接遍历 catalog
/// 会把某个回退面误当主面。
///
/// 返回 `true` 表示引擎已提交；`false` 表示没有可重建的字体链或引擎绑定失败
/// （此时旧引擎保持可用，调用方仍可继续布局，只是字号暂时停留在旧 DPR）。
/// 候选的 DPI 缩放字体引擎。
///
/// 由 [`prepare_engine_for_scale`] 在**不修改** [`SoftBackend`] 的前提下构建；
/// 调用方确认尺寸/DPR 事务可以提交后，再用 [`SoftBackend::install_font_engine`]
/// 原子替换旧引擎。
pub(crate) struct ScaleEngineCandidate {
    pub(crate) engine: Box<dyn FontEngine>,
    pub(crate) cell: Size,
}

/// 按目标 DPR 构建新的字体引擎候选，但不提交任何状态。
///
/// 读取当前 `SoftBackend` 的字体上下文快照与 face 链，按 `logical_size_px ×
/// dpi_scale` 物理化字号与单元格。失败时返回错误字符串，`SoftBackend` 的
/// DPR、引擎、图集和缓存均保持原样。
pub(crate) fn prepare_engine_for_scale(
    soft: &SoftBackend,
    logical_size_px: f32,
    dpi_scale: f32,
) -> Result<ScaleEngineCandidate, String> {
    let dpi = if dpi_scale.is_finite() && dpi_scale > 0.0 {
        dpi_scale
    } else {
        1.0
    };
    let physical_size_px = (logical_size_px * dpi).max(1.0);
    let (cell_w, cell_h) = y901_render::cell_metrics_for(physical_size_px);
    let cell = Size::new(cell_w, cell_h);
    let snapshot = soft.font_context().snapshot();
    let catalog = snapshot.catalog();
    let context = soft.font_context().identity();
    let mut chain: Vec<Arc<FaceSlot>> = Vec::new();
    for face in 0..u16::MAX {
        let Some(shaping) = soft.font_engine().shaping_face(face) else {
            break;
        };
        let Some(face_id) = shaping.resolved_face() else {
            // legacy 引擎没有精确 face 身份；不冒险按顺序猜。
            chain.clear();
            break;
        };
        let Some(slot) = catalog.face(face_id) else {
            return Err(format!("DPI 变化后找不到 face {face_id:?}"));
        };
        chain.push(Arc::clone(slot));
    }
    let (engine, cell) =
        build_engine_from_faces(context, snapshot, chain.iter(), physical_size_px, cell)
            .map_err(|error| error.to_string())?;
    Ok(ScaleEngineCandidate { engine, cell })
}

#[cfg(test)]
pub(crate) fn rebuild_engine_for_scale(soft: &mut SoftBackend, logical_size_px: f32) -> bool {
    let candidate = match prepare_engine_for_scale(soft, logical_size_px, soft.dpi_scale()) {
        Ok(candidate) => candidate,
        Err(error) => {
            crate::bindings::console_log(&format!(
                "[y901] DPI 变化后重建字体引擎失败，保留旧引擎：{error}"
            ));
            return false;
        }
    };
    if soft
        .install_font_engine(candidate.engine, candidate.cell)
        .is_err()
    {
        crate::bindings::console_log("[y901] DPI 变化后字体引擎上下文绑定失败，保留旧引擎");
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_render::backend_font::FontSelectionRequest;
    use y901_ui::TextMetrics;

    const LATIN: &[u8] = include_bytes!("../../y901-render/testdata/fonts/DejaVuSans.ttf");
    const LATIN_MONO: &[u8] = include_bytes!("../../y901-render/testdata/fonts/DejaVuSansMono.ttf");
    const TTC: &[u8] = include_bytes!("../../y901-render/testdata/fonts/DejaVu-test.ttc");
    const VARIABLE: &[u8] = include_bytes!("../../y901-render/testdata/fonts/NotoSansVar-test.ttf");

    const SIZE_PX: f32 = 16.0;
    const CELL: Size = Size::new(8.0, 16.0);

    fn soft() -> SoftBackend {
        SoftBackend::new_headless(80, 60, Box::new(WasmFontEngine::new()), CELL)
            .expect("headless soft backend")
    }

    fn spec(role: FontRole, family: &str, face_index: Option<u32>) -> FontRegistrationSpec {
        FontRegistrationSpec {
            family: FontFamily::new(family),
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            role,
            face_index,
        }
    }

    fn sync(registry: &mut ExplicitFontRegistry, soft: &mut SoftBackend) -> FontContextRevision {
        registry
            .sync_to(soft, SIZE_PX, CELL)
            .expect("sync explicit fonts")
    }

    #[test]
    fn ttc_faces_share_one_resource_with_distinct_face_indices() {
        let mut soft = soft();
        let mut registry = ExplicitFontRegistry::new(soft.font_context().identity());
        let primary = registry
            .register(
                spec(FontRole::Primary, "DejaVu Sans", Some(0)),
                TTC.to_vec(),
            )
            .expect("primary face 0");
        let fallback = registry
            .register(
                spec(FontRole::Fallback, "DejaVu Sans Mono", Some(1)),
                TTC.to_vec(),
            )
            .expect("fallback face 1");
        assert_ne!(primary, fallback);
        let revision = sync(&mut registry, &mut soft);
        assert!(revision > FontContextRevision::INITIAL);

        let catalog = soft.font_context().catalog();
        assert_eq!(catalog.len(), 2);
        let slots: Vec<_> = catalog.faces().collect();
        assert_eq!(slots[0].face_index(), 0);
        assert_eq!(slots[1].face_index(), 1);
        assert_eq!(
            slots[0].id().resource(),
            slots[1].id().resource(),
            "same bytes must share one FontResourceId across collection faces"
        );
        assert_ne!(slots[0].id(), slots[1].id());
        assert!(format!("{catalog:?}").contains("ExplicitBytes"));
    }

    #[test]
    fn invalid_face_index_fails_without_mutating_revision_or_catalog() {
        let mut soft = soft();
        let mut registry = ExplicitFontRegistry::new(soft.font_context().identity());
        let primary = registry
            .register(spec(FontRole::Primary, "DejaVu Sans", None), LATIN.to_vec())
            .expect("primary");
        let revision = sync(&mut registry, &mut soft);
        let before = soft.font_context().catalog();

        let error = registry
            .replace(
                primary,
                spec(FontRole::Primary, "DejaVu Sans", Some(9)),
                TTC.to_vec(),
            )
            .expect_err("face 9 is out of range");
        assert!(matches!(
            error,
            FontRegistryError::InvalidFaceIndex {
                face_index: 9,
                face_count: Some(2)
            }
        ));
        assert_eq!(registry.len(), 1);
        assert_eq!(sync(&mut registry, &mut soft), revision);
        assert_eq!(soft.font_context().catalog(), before);
    }

    #[test]
    fn duplicate_registration_is_noop_and_actual_change_bumps_once() {
        let mut soft = soft();
        let mut registry = ExplicitFontRegistry::new(soft.font_context().identity());
        let initial = soft.font_context().revision();

        assert!(registry.set_primary(LATIN.to_vec(), None).expect("primary"));
        let first = sync(&mut registry, &mut soft);
        assert_eq!(first.get(), initial.get() + 1);

        assert!(!registry
            .set_primary(LATIN.to_vec(), None)
            .expect("duplicate primary"));
        assert_eq!(sync(&mut registry, &mut soft), first);

        assert!(registry
            .add_fallback(LATIN_MONO.to_vec(), None)
            .expect("fallback"));
        let second = sync(&mut registry, &mut soft);
        assert_eq!(second.get(), first.get() + 1);

        assert!(!registry
            .add_fallback(LATIN_MONO.to_vec(), None)
            .expect("duplicate fallback"));
        assert_eq!(sync(&mut registry, &mut soft), second);
        assert_eq!(soft.font_context().catalog().len(), 2);
    }

    #[test]
    fn equal_bytes_reuse_resource_identity_and_new_bytes_allocate_new_one() {
        let mut soft = soft();
        let mut registry = ExplicitFontRegistry::new(soft.font_context().identity());
        let primary = registry
            .register(spec(FontRole::Primary, "DejaVu Sans", None), LATIN.to_vec())
            .expect("primary");
        registry
            .register(
                spec(FontRole::Fallback, "DejaVu Sans Mono", None),
                LATIN_MONO.to_vec(),
            )
            .expect("fallback");
        sync(&mut registry, &mut soft);
        let first_id = soft
            .font_context()
            .catalog()
            .faces()
            .next()
            .expect("primary face")
            .id()
            .resource();

        assert!(!registry
            .replace(
                primary,
                spec(FontRole::Primary, "DejaVu Sans", None),
                LATIN.to_vec()
            )
            .expect("equal replacement is a no-op"));
        assert_eq!(sync(&mut registry, &mut soft).get(), 2);

        // 换不同字节验证新资源 ID。
        assert!(registry
            .replace(
                primary,
                spec(FontRole::Primary, "DejaVu Sans", None),
                LATIN_MONO.to_vec()
            )
            .expect("different bytes"));
        let second = sync(&mut registry, &mut soft);
        assert_eq!(second.get(), 3);
        let second_id = soft
            .font_context()
            .catalog()
            .faces()
            .next()
            .expect("replaced primary face")
            .id()
            .resource();
        assert_ne!(second_id, first_id);
    }

    #[test]
    fn role_swap_changes_engine_chain_without_catalog_change_and_bumps_once() {
        let mut soft = soft();
        let mut registry = ExplicitFontRegistry::new(soft.font_context().identity());
        let primary = registry
            .register(spec(FontRole::Primary, "DejaVu Sans", None), LATIN.to_vec())
            .expect("primary");
        let fallback = registry
            .register(
                spec(FontRole::Fallback, "DejaVu Sans Mono", None),
                LATIN_MONO.to_vec(),
            )
            .expect("fallback");
        let first = sync(&mut registry, &mut soft);
        let catalog_before = soft.font_context().catalog();
        let legacy_before = TextMetrics::font_revision(&soft);

        assert!(registry
            .replace(
                primary,
                spec(FontRole::Fallback, "DejaVu Sans", None),
                LATIN.to_vec()
            )
            .expect("demote primary"));
        assert!(registry
            .replace(
                fallback,
                spec(FontRole::Primary, "DejaVu Sans Mono", None),
                LATIN_MONO.to_vec()
            )
            .expect("promote fallback"));
        let second = sync(&mut registry, &mut soft);

        assert_eq!(second.get(), first.get() + 1);
        assert_eq!(soft.font_context().catalog(), catalog_before);
        assert_eq!(TextMetrics::font_revision(&soft), legacy_before + 1);
    }

    #[test]
    fn unregister_and_clear_drive_lifecycle_revisions() {
        let mut soft = soft();
        let mut registry = ExplicitFontRegistry::new(soft.font_context().identity());
        let primary = registry
            .register(spec(FontRole::Primary, "DejaVu Sans", None), LATIN.to_vec())
            .expect("primary");
        let fallback = registry
            .register(
                spec(FontRole::Fallback, "DejaVu Sans Mono", None),
                LATIN_MONO.to_vec(),
            )
            .expect("fallback");
        let first = sync(&mut registry, &mut soft);

        let missing = FontRegistrationId::from_raw(999).expect("non-zero id");
        assert!(!registry.unregister(missing).expect("missing id"));
        assert_eq!(sync(&mut registry, &mut soft), first);

        assert!(registry.unregister(fallback).expect("remove fallback"));
        let second = sync(&mut registry, &mut soft);
        assert_eq!(second.get(), first.get() + 1);
        assert_eq!(soft.font_context().catalog().len(), 1);

        assert!(registry.unregister(primary).expect("remove primary"));
        let third = sync(&mut registry, &mut soft);
        assert_eq!(third.get(), second.get() + 1);
        assert!(soft.font_context().catalog().is_empty());

        assert!(!registry.clear());
        assert_eq!(sync(&mut registry, &mut soft), third);
    }

    #[test]
    fn fallback_without_primary_is_staged_without_bumping_revision() {
        let mut soft = soft();
        let mut registry = ExplicitFontRegistry::new(soft.font_context().identity());
        let initial = soft.font_context().revision();

        assert!(registry
            .add_fallback(LATIN_MONO.to_vec(), None)
            .expect("staged fallback"));
        assert_eq!(sync(&mut registry, &mut soft), initial);
        assert_eq!(registry.len(), 1);
        assert!(soft.font_context().catalog().is_empty());

        assert!(registry.set_primary(LATIN.to_vec(), None).expect("primary"));
        let after = sync(&mut registry, &mut soft);
        assert_eq!(after.get(), initial.get() + 1);
        assert_eq!(soft.font_context().catalog().len(), 2);
    }

    #[test]
    fn unknown_registration_and_context_mismatch_are_fail_closed() {
        let first_soft = soft();
        let mut second_soft = soft();
        let mut registry = ExplicitFontRegistry::new(first_soft.font_context().identity());
        let unknown = FontRegistrationId::from_raw(7).expect("non-zero id");
        assert_eq!(
            registry
                .replace(unknown, spec(FontRole::Primary, "X", None), LATIN.to_vec())
                .expect_err("unknown id"),
            FontRegistryError::UnknownRegistration(unknown)
        );
        assert!(matches!(
            registry.sync_to(&mut second_soft, SIZE_PX, CELL),
            Err(FontRegistryError::SoftContextMismatch)
        ));
        assert!(first_soft.font_context().catalog().is_empty());
        assert!(second_soft.font_context().catalog().is_empty());
    }

    #[test]
    fn replace_with_same_bytes_and_new_metadata_reuses_resource() {
        let mut soft = soft();
        let mut registry = ExplicitFontRegistry::new(soft.font_context().identity());
        let primary = registry
            .register(spec(FontRole::Primary, "DejaVu Sans", None), LATIN.to_vec())
            .expect("primary");
        let first = sync(&mut registry, &mut soft);
        let resource_before = soft
            .font_context()
            .catalog()
            .faces()
            .next()
            .expect("primary")
            .id()
            .resource();
        let legacy_before = TextMetrics::font_revision(&soft);
        assert!(
            soft.font_engine().styled_font_selection_supported(),
            "registry engine must expose the published catalog snapshot"
        );
        let old_request = FontSelectionRequest::new(
            FontFamily::new("DejaVu Sans"),
            FontWeight::NORMAL,
            FontStyle::Normal,
        );
        assert_eq!(
            soft.font_engine()
                .font_selection_faces(&old_request)
                .map(|faces| faces.len()),
            Some(1)
        );

        assert!(registry
            .replace(
                primary,
                FontRegistrationSpec {
                    family: FontFamily::new("Renamed"),
                    weight: FontWeight::BOLD,
                    style: FontStyle::Italic,
                    role: FontRole::Primary,
                    face_index: None,
                },
                LATIN.to_vec()
            )
            .expect("metadata change"));
        let second = sync(&mut registry, &mut soft);
        assert_eq!(second.get(), first.get() + 1);
        assert_eq!(
            soft.font_context()
                .catalog()
                .faces()
                .next()
                .expect("primary")
                .id()
                .resource(),
            resource_before
        );
        assert_eq!(TextMetrics::font_revision(&soft), legacy_before);
        let engine = soft.font_engine();
        assert!(engine.styled_font_selection_supported());
        assert!(
            engine.font_selection_faces(&old_request).is_none(),
            "metadata-only sync must replace the engine snapshot"
        );
        let renamed_request = FontSelectionRequest::new(
            FontFamily::new("Renamed"),
            FontWeight::BOLD,
            FontStyle::Italic,
        );
        assert_eq!(
            engine
                .font_selection_faces(&renamed_request)
                .map(|faces| faces.len()),
            Some(1)
        );
    }

    #[test]
    fn dpr_rebuild_scales_engine_and_preserves_face_identity_and_order() {
        let mut soft = soft();
        let mut registry = ExplicitFontRegistry::new(soft.font_context().identity());
        registry
            .register(spec(FontRole::Primary, "DejaVu Sans", None), LATIN.to_vec())
            .expect("primary");
        registry
            .register(
                spec(FontRole::Fallback, "DejaVu Sans Mono", None),
                LATIN_MONO.to_vec(),
            )
            .expect("fallback");
        sync(&mut registry, &mut soft);
        let ids_before: Vec<_> = (0..2)
            .filter_map(|face| {
                soft.font_engine()
                    .shaping_face(face)
                    .and_then(|shaping| shaping.resolved_face().cloned())
            })
            .collect();
        assert_eq!(ids_before.len(), 2, "primary + one fallback");
        assert_eq!(soft.font_engine().size_px(), SIZE_PX);

        soft.set_dpi_scale(2.0);
        assert!(rebuild_engine_for_scale(&mut soft, SIZE_PX));

        assert_eq!(soft.font_engine().size_px(), SIZE_PX * 2.0);
        assert_eq!(soft.cell_size(), Size::new(16.0, 32.0));
        assert!(
            soft.font_engine().styled_font_selection_supported(),
            "DPI rebuild must preserve styled-selection capability"
        );
        let request = FontSelectionRequest::new(
            FontFamily::new("DejaVu Sans"),
            FontWeight::NORMAL,
            FontStyle::Normal,
        );
        assert_eq!(
            soft.font_engine()
                .font_selection_faces(&request)
                .map(|faces| faces.len()),
            Some(1)
        );
        let ids_after: Vec<_> = (0..2)
            .filter_map(|face| {
                soft.font_engine()
                    .shaping_face(face)
                    .and_then(|shaping| shaping.resolved_face().cloned())
            })
            .collect();
        assert_eq!(
            ids_after, ids_before,
            "face identity and chain order must survive"
        );
    }

    #[test]
    fn dpr_rebuild_scales_placeholder_engine_cell_and_metrics() {
        let mut soft = soft();
        assert_eq!(soft.cell_size(), CELL);
        soft.set_dpi_scale(2.0);
        assert!(rebuild_engine_for_scale(&mut soft, SIZE_PX));
        assert_eq!(soft.font_engine().size_px(), SIZE_PX * 2.0);
        assert_eq!(soft.cell_size(), Size::new(16.0, 32.0));
        assert_eq!(soft.font_engine().ascent(), 32.0 * 0.8);
        assert_eq!(soft.font_engine().descent(), 32.0 * 0.2);
    }

    #[test]
    fn prepare_engine_for_scale_is_side_effect_free_until_commit() {
        let mut soft = soft();
        let mut registry = ExplicitFontRegistry::new(soft.font_context().identity());
        registry
            .register(spec(FontRole::Primary, "DejaVu Sans", None), LATIN.to_vec())
            .expect("primary");
        sync(&mut registry, &mut soft);
        let revision_before = TextMetrics::font_revision(&soft);

        let candidate = prepare_engine_for_scale(&soft, SIZE_PX, 2.0).expect("candidate at dpr 2");
        assert_eq!(soft.dpi_scale(), 1.0, "prepare must not change soft dpr");
        assert_eq!(
            soft.font_engine().size_px(),
            SIZE_PX,
            "prepare must not replace the engine"
        );
        assert_eq!(soft.cell_size(), CELL);
        assert_eq!(
            TextMetrics::font_revision(&soft),
            revision_before,
            "prepare must not bump the legacy font revision"
        );
        assert_eq!(candidate.engine.size_px(), SIZE_PX * 2.0);
        assert_eq!(candidate.cell, Size::new(16.0, 32.0));
        let candidate_ascent = candidate.engine.ascent();
        assert!(
            candidate_ascent > soft.font_engine().ascent(),
            "candidate metrics must already be physicalized for the target dpr"
        );

        soft.set_dpi_scale(2.0);
        soft.install_font_engine(candidate.engine, candidate.cell)
            .expect("commit candidate");
        assert_eq!(soft.font_engine().size_px(), SIZE_PX * 2.0);
        assert_eq!(soft.font_engine().ascent(), candidate_ascent);
        assert_eq!(soft.cell_size(), Size::new(16.0, 32.0));
        assert_eq!(TextMetrics::font_revision(&soft), revision_before + 1);

        let invalid = prepare_engine_for_scale(&soft, SIZE_PX, f32::NAN)
            .expect("invalid dpr falls back to 1x");
        assert_eq!(
            invalid.engine.size_px(),
            SIZE_PX,
            "non-finite dpr must fall back to 1.0"
        );
    }

    fn primary_soft_with_variation(weight: f32) -> (SoftBackend, ExplicitFontRegistry) {
        let mut soft = soft();
        let mut registry = ExplicitFontRegistry::new(soft.font_context().identity());
        registry
            .register_with_variation(
                spec(FontRole::Primary, "Noto Sans Variable", None),
                VARIABLE.to_vec(),
                VariationKey::new([(*b"wght", weight)]),
            )
            .expect("variable primary");
        sync(&mut registry, &mut soft);
        (soft, registry)
    }

    #[test]
    fn variable_font_registration_preserves_variation_in_catalog_and_engine() {
        let (light, _light_registry) = primary_soft_with_variation(400.0);
        let (bold, _bold_registry) = primary_soft_with_variation(700.0);

        let light_catalog = light.font_context().catalog();
        let light_slot = light_catalog.faces().next().expect("light primary slot");
        assert_eq!(
            light_slot.id().variation().iter().collect::<Vec<_>>(),
            vec![(*b"wght", 400.0)]
        );
        assert_eq!(
            light
                .font_engine()
                .shaping_face(0)
                .and_then(|face| face.resolved_face().cloned())
                .map(|face| face.variation().clone()),
            Some(VariationKey::new([(*b"wght", 400.0)]))
        );

        let bold_catalog = bold.font_context().catalog();
        let bold_slot = bold_catalog.faces().next().expect("bold primary slot");
        assert_eq!(
            bold_slot.id().variation().iter().collect::<Vec<_>>(),
            vec![(*b"wght", 700.0)]
        );
        assert_eq!(
            bold.font_engine()
                .shaping_face(0)
                .and_then(|face| face.resolved_face().cloned())
                .map(|face| face.variation().clone()),
            Some(VariationKey::new([(*b"wght", 700.0)]))
        );
        assert_ne!(light_slot.id(), bold_slot.id());

        let light_width = light.font_engine().advance('H', SIZE_PX);
        let bold_width = bold.font_engine().advance('H', SIZE_PX);
        assert!(
            bold_width > light_width,
            "HVAR advance must reflect the registered wght instance: light={light_width}, bold={bold_width}"
        );
    }

    #[test]
    fn replacing_only_variation_reuses_resource_and_bumps_revision_once() {
        let mut soft = soft();
        let mut registry = ExplicitFontRegistry::new(soft.font_context().identity());
        let primary = registry
            .register_with_variation(
                spec(FontRole::Primary, "Noto Sans Variable", None),
                VARIABLE.to_vec(),
                VariationKey::new([(*b"wght", 400.0)]),
            )
            .expect("variable primary");
        let first = sync(&mut registry, &mut soft);
        let first_slot = soft
            .font_context()
            .catalog()
            .faces()
            .next()
            .expect("first variable face")
            .clone();

        assert!(!registry
            .replace_with_variation(
                primary,
                spec(FontRole::Primary, "Noto Sans Variable", None),
                VARIABLE.to_vec(),
                VariationKey::new([(*b"wght", 400.0)]),
            )
            .expect("identical variation is a no-op"));
        assert_eq!(sync(&mut registry, &mut soft), first);

        assert!(registry
            .replace_with_variation(
                primary,
                spec(FontRole::Primary, "Noto Sans Variable", None),
                VARIABLE.to_vec(),
                VariationKey::new([(*b"wght", 700.0)]),
            )
            .expect("variation-only change"));
        let second = sync(&mut registry, &mut soft);
        assert_eq!(second.get(), first.get() + 1);
        let second_catalog = soft.font_context().catalog();
        let second_slot = second_catalog
            .faces()
            .next()
            .expect("replaced variable face");
        assert_eq!(
            second_slot.id().resource(),
            first_slot.id().resource(),
            "variation-only replacement must reuse the font resource"
        );
        assert_ne!(second_slot.id(), first_slot.id());
        assert_eq!(
            second_slot.id().variation().iter().collect::<Vec<_>>(),
            vec![(*b"wght", 700.0)]
        );

        assert!(rebuild_engine_for_scale_for_test(&mut soft, SIZE_PX));
        assert_eq!(
            soft.font_engine()
                .shaping_face(0)
                .and_then(|face| face.resolved_face().cloned())
                .map(|face| face.variation().clone()),
            Some(VariationKey::new([(*b"wght", 700.0)])),
            "DPI rebuild must preserve the exact variation identity"
        );
    }

    fn rebuild_engine_for_scale_for_test(soft: &mut SoftBackend, size: f32) -> bool {
        soft.set_dpi_scale(2.0);
        rebuild_engine_for_scale(soft, size)
    }

    #[test]
    fn invalid_variation_fails_closed_without_mutating_registry() {
        let mut soft = soft();
        let mut registry = ExplicitFontRegistry::new(soft.font_context().identity());
        let revision = soft.font_context().revision();

        let unknown = registry
            .register_with_variation(
                spec(FontRole::Primary, "Noto Sans Variable", None),
                VARIABLE.to_vec(),
                VariationKey::new([(*b"zzzz", 1.0)]),
            )
            .expect_err("unknown axis must fail");
        assert_eq!(unknown, FontRegistryError::UnknownVariationAxis(*b"zzzz"));

        let out_of_range = registry
            .register_with_variation(
                spec(FontRole::Primary, "Noto Sans Variable", None),
                VARIABLE.to_vec(),
                VariationKey::new([(*b"wght", 99.0)]),
            )
            .expect_err("out-of-range axis must fail");
        assert_eq!(
            out_of_range,
            FontRegistryError::VariationOutOfRange {
                axis: *b"wght",
                value_bits: 99.0f32.to_bits(),
                min_bits: 100.0f32.to_bits(),
                max_bits: 900.0f32.to_bits(),
            }
        );

        let unsupported = registry
            .register_with_variation(
                spec(FontRole::Primary, "DejaVu Sans", None),
                LATIN.to_vec(),
                VariationKey::new([(*b"wght", 700.0)]),
            )
            .expect_err("non-variable font has no variation coordinates");
        assert_eq!(unsupported, FontRegistryError::VariationUnsupported);

        assert_eq!(registry.len(), 0);
        assert_eq!(soft.font_context().revision(), revision);
        assert!(soft.font_context().catalog().is_empty());
        assert_eq!(sync(&mut registry, &mut soft), revision);
    }
}
