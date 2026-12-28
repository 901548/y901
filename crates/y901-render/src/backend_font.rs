//! Backend 字体集成接口（T1 Level 3）。
//!
//! 本模块冻结后端与 renderer 之间的字体上下文身份、字体资源身份与
//! [`FontLocator`] 契约。它是 `#[doc(hidden)] pub` 的集成接口，**不从
//! `y901` facade 重新导出**，在 T1 也不承诺 SemVer 稳定性。
//!
//! T1 只提供身份与数据契约，不实现完整字体解析、平台 fallback、TTC/OTC
//! 多 face 或 DirectWrite custom font loader。首阶段保持：`MyFontEngine`
//! 同时负责 shaping 和 rasterization，D3D11 只负责上传 atlas；DirectWrite
//! legacy 路径继续独立兼容，不混用另一条路径产生的 glyph ID。

use std::fmt;
use std::sync::{Arc, Mutex};

pub use y901_ui::FontStretch;
use y901_ui::{
    FontFallback, FontFamily, FontGeneration, FontLanguage, FontMetrics, FontPolicy, FontStyle,
    FontWeight,
};

// ---------------------------------------------------------------------------
// Identity allocation
// ---------------------------------------------------------------------------

// WASM 身份唯一性边界（以 rustc 1.92.0 实测为准）：
// - 默认 `wasm32-unknown-unknown` 支持 `target_has_atomic="64"`，但不暴露
//   `target_feature="atomics"`；
// - 即使传入 `-C target-feature=+atomics`，rustc 只给出 unstable-feature
//   警告，`--print cfg` 仍不暴露该键，因此稳定工具链上下列 atomics 分支
//   不可达，wasm 始终走线程局部 `Cell` 分配器；
// - 线程局部分配器只保证**当前 WASM 执行上下文内**唯一，不保证不同 Worker
//   之间唯一；跨 Worker 共享资源必须改用经过验证的共享身份机制，当前未实现，
//   atomics 分支也尚未在共享内存运行时验证（NOT VERIFIED）。

#[cfg(any(
    all(not(target_arch = "wasm32"), target_has_atomic = "64"),
    all(
        target_arch = "wasm32",
        target_feature = "atomics",
        target_has_atomic = "64"
    )
))]
use std::sync::atomic::AtomicU64;

/// 64-bit 身份/资源 ID 分配器。
///
/// 从 `1` 开始发放；`u64::MAX` 可以发放一次，之后计数器的下一个值变为 `0`，
/// 表示永久耗尽。`0` 本身从不发放，作为无效/耗尽哨兵。分配器不回绕，也就
/// 不会复用仍可能存在于旧缓存中的 ID。
#[cfg(any(
    all(not(target_arch = "wasm32"), target_has_atomic = "64"),
    all(
        target_arch = "wasm32",
        target_feature = "atomics",
        target_has_atomic = "64"
    )
))]
mod id_alloc {
    use super::AtomicU64;
    use std::sync::atomic::Ordering;

    pub(super) fn allocate(counter: &AtomicU64) -> Option<u64> {
        counter
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current: u64| {
                if current == 0 {
                    None
                } else {
                    Some(current.checked_add(1).unwrap_or(0))
                }
            })
            .ok()
    }
}

#[cfg(any(test, all(target_arch = "wasm32", not(target_feature = "atomics"))))]
mod cell_id_alloc {
    use std::cell::Cell;

    pub(super) fn allocate(counter: &Cell<u64>) -> Option<u64> {
        let current = counter.get();
        if current == 0 {
            return None;
        }
        let next = current.checked_add(1).unwrap_or(0);
        counter.set(next);
        Some(current)
    }
}

#[cfg(all(
    target_arch = "wasm32",
    target_feature = "atomics",
    not(target_has_atomic = "64")
))]
compile_error!(
    "y901-render requires 64-bit atomics when wasm32 atomics/SharedArrayBuffer are enabled; \
     cross-worker font identities cannot use a thread-local allocator"
);

#[cfg(all(not(target_arch = "wasm32"), not(target_has_atomic = "64")))]
compile_error!(
    "y901-render requires 64-bit atomics for FontContextIdentity/FontResourceId on \
     non-WASM targets; provide a real allocator before enabling this target"
);

#[cfg(any(
    all(not(target_arch = "wasm32"), target_has_atomic = "64"),
    all(
        target_arch = "wasm32",
        target_feature = "atomics",
        target_has_atomic = "64"
    )
))]
static NEXT_CONTEXT_ID: AtomicU64 = AtomicU64::new(1);
#[cfg(any(
    all(not(target_arch = "wasm32"), target_has_atomic = "64"),
    all(
        target_arch = "wasm32",
        target_feature = "atomics",
        target_has_atomic = "64"
    )
))]
static NEXT_RESOURCE_ID: AtomicU64 = AtomicU64::new(1);

#[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
std::thread_local! {
    static NEXT_CONTEXT_ID: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
    static NEXT_RESOURCE_ID: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
}

#[cfg(any(
    all(not(target_arch = "wasm32"), target_has_atomic = "64"),
    all(
        target_arch = "wasm32",
        target_feature = "atomics",
        target_has_atomic = "64"
    )
))]
fn allocate_context_id() -> Option<u64> {
    id_alloc::allocate(&NEXT_CONTEXT_ID)
}

#[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
fn allocate_context_id() -> Option<u64> {
    NEXT_CONTEXT_ID.with(cell_id_alloc::allocate)
}

#[cfg(any(
    all(not(target_arch = "wasm32"), target_has_atomic = "64"),
    all(
        target_arch = "wasm32",
        target_feature = "atomics",
        target_has_atomic = "64"
    )
))]
fn allocate_resource_id() -> Option<u64> {
    id_alloc::allocate(&NEXT_RESOURCE_ID)
}

#[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
fn allocate_resource_id() -> Option<u64> {
    NEXT_RESOURCE_ID.with(cell_id_alloc::allocate)
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// 字体上下文/资源身份操作失败。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontContextError {
    /// `FontContextIdentity` 空间已耗尽（永不回绕、不复用历史 ID）。
    IdentityExhausted,
    /// `FontResourceId` 空间已耗尽。
    ResourceIdExhausted,
    /// 同一上下文的 revision 已达 `u64::MAX`，无法继续递增。
    RevisionExhausted,
    /// catalog 中的 face 属于另一个字体上下文。
    CatalogContextMismatch,
}

impl fmt::Display for FontContextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IdentityExhausted => f.write_str("font context identity space exhausted"),
            Self::ResourceIdExhausted => f.write_str("font resource id space exhausted"),
            Self::RevisionExhausted => f.write_str("font context revision exhausted"),
            Self::CatalogContextMismatch => {
                f.write_str("font catalog contains a face from another context")
            }
        }
    }
}

impl std::error::Error for FontContextError {}

// ---------------------------------------------------------------------------
// Identity types
// ---------------------------------------------------------------------------

/// 一个 [`FontContext`] 生命周期的唯一身份。
///
/// Native 使用进程级 64-bit atomic 分配器；启用 WASM atomics 时使用共享内存内的
/// 64-bit atomic 分配器。默认 WASM 单线程目标不要求 atomics/SharedArrayBuffer，
/// 使用模块/线程局部计数器；该模式下的身份不能与另一个 Worker 中独立分配的
/// 身份合并。`0` 从不发放，表示无效/耗尽，裸指针地址不得作为永久 identity。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FontContextIdentity(u64);

impl FontContextIdentity {
    /// 分配一个新的上下文身份；空间耗尽时返回错误且不回绕。
    pub fn allocate() -> Result<Self, FontContextError> {
        allocate_context_id()
            .map(Self)
            .ok_or(FontContextError::IdentityExhausted)
    }

    /// 从已知非零值构造（测试、反序列化或显式恢复场景）。
    pub const fn from_nonzero(value: u64) -> Option<Self> {
        if value == 0 {
            None
        } else {
            Some(Self(value))
        }
    }

    /// 非零原始身份值。
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// 同一 [`FontContext`] 内部字体环境变化的单调 revision。
///
/// 创建时从 `1` 开始。字体资源集合、fallback policy 或系统字体集合刷新等
/// 影响 resolution 的变化才递增；widget 的 weight/style、字号、DPI、文本
/// 内容与颜色变化不得递增它。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FontContextRevision(u64);

impl FontContextRevision {
    /// 新上下文的初始 revision。
    pub const INITIAL: Self = Self(1);

    /// 从已知非零值构造。
    pub const fn from_nonzero(value: u64) -> Option<Self> {
        if value == 0 {
            None
        } else {
            Some(Self(value))
        }
    }

    /// 非零原始 revision 值。
    pub const fn get(self) -> u64 {
        self.0
    }

    /// checked 递增；溢出返回错误且不改变自身。
    pub fn checked_next(self) -> Result<Self, FontContextError> {
        self.0
            .checked_add(1)
            .map(Self)
            .ok_or(FontContextError::RevisionExhausted)
    }
}

/// 一个不可变已加载字体资源快照的全局唯一身份。
///
/// 分配器进程级单调递增且不回绕；同一显式共享的
/// [`FontResourceSnapshot`] 复用同一 ID，独立重新加载会得到新 ID。它只标识
/// 字体字节快照本身，不标识 family 或路径；TTC/OTC 的 collection index 由
/// [`ResolvedFaceId::face_index`] 表达，二者不得混用。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FontResourceId(u64);

impl FontResourceId {
    /// 分配新的字体资源身份；空间耗尽时返回错误且不回绕。
    pub fn allocate() -> Result<Self, FontContextError> {
        allocate_resource_id()
            .map(Self)
            .ok_or(FontContextError::ResourceIdExhausted)
    }

    /// 从已知非零值构造。
    pub const fn from_nonzero(value: u64) -> Option<Self> {
        if value == 0 {
            None
        } else {
            Some(Self(value))
        }
    }

    /// 非零原始资源 ID。
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// 一次不可变的已加载字体资源快照。
///
/// 克隆共享同一 [`FontResourceId`] 与 `Arc<[u8]>`；重新读取文件或从同一份
/// 字节独立构造会分配新 ID。身份不根据路径、SHA-256 或 `Arc` 指针自动合并。
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct FontResourceSnapshot {
    id: FontResourceId,
    data: Arc<[u8]>,
}

impl FontResourceSnapshot {
    /// 从拥有的字节构造新快照并分配新 ID。
    pub fn from_bytes(data: Vec<u8>) -> Result<Self, FontContextError> {
        Ok(Self {
            id: FontResourceId::allocate()?,
            data: Arc::from(data),
        })
    }

    /// 从已共享的字节构造新快照并分配新 ID。
    ///
    /// `Arc` 指针相同并不自动代表身份相同；需要共享身份时请克隆已有快照。
    pub fn from_shared_bytes(data: Arc<[u8]>) -> Result<Self, FontContextError> {
        Ok(Self {
            id: FontResourceId::allocate()?,
            data,
        })
    }

    /// 用显式 ID 重建快照（仅供测试或受控恢复场景）。
    pub fn from_parts(id: FontResourceId, data: Arc<[u8]>) -> Self {
        Self { id, data }
    }

    /// 快照身份。
    pub fn id(&self) -> FontResourceId {
        self.id
    }

    /// 完整字体资源字节；TTC/OTC 保留完整 collection。
    pub fn data(&self) -> &Arc<[u8]> {
        &self.data
    }
}

// ---------------------------------------------------------------------------
// FontContext
// ---------------------------------------------------------------------------

/// 一个一致发布的字体上下文视图：revision、policy 与 catalog 来自同一次提交。
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct FontContextSnapshot {
    revision: FontContextRevision,
    policy: FontPolicy,
    catalog: Arc<FontCatalog>,
}

impl FontContextSnapshot {
    /// 同一快照内的 revision。
    pub fn revision(&self) -> FontContextRevision {
        self.revision
    }

    /// 同一快照内的上下文级策略。
    pub fn policy(&self) -> &FontPolicy {
        &self.policy
    }

    /// 同一快照内的不可变字体目录。
    pub fn catalog(&self) -> &Arc<FontCatalog> {
        &self.catalog
    }
}

#[derive(Debug)]
struct FontContextState {
    snapshot: Arc<FontContextSnapshot>,
}

/// 一个字体上下文：持有身份、revision、上下文级策略与不可变字体目录。
///
/// 生命周期按 backend 实例管理：backend 重建并创建新 `FontContext` 时获得新
/// `FontContextIdentity`。同一上下文中，policy 或资源集合变化通过
/// [`FontContext::bump_revision`] / [`FontContext::set_policy`] /
/// [`FontContext::replace_catalog`] 递增 revision。revision、policy 与 catalog
/// 作为同一不可变快照发布，读者不会观察到新 catalog 配旧 revision。
/// revision 递增使用 checked arithmetic：溢出时返回错误且旧状态保持不变。
#[derive(Debug)]
pub struct FontContext {
    identity: FontContextIdentity,
    state: Mutex<FontContextState>,
}

impl FontContext {
    /// 创建带空策略的新上下文。
    pub fn new() -> Result<Self, FontContextError> {
        Self::with_policy(FontPolicy::default())
    }

    /// 创建带初始策略的新上下文；revision 初始化为 `1`。
    pub fn with_policy(policy: FontPolicy) -> Result<Self, FontContextError> {
        let identity = FontContextIdentity::allocate()?;
        Ok(Self {
            identity,
            state: Mutex::new(FontContextState {
                snapshot: Arc::new(FontContextSnapshot {
                    revision: FontContextRevision::INITIAL,
                    policy,
                    catalog: Arc::new(FontCatalog::empty(identity)),
                }),
            }),
        })
    }

    /// 用显式身份构造上下文（供测试与需要受控身份的集成层使用）。
    pub fn with_identity(
        identity: FontContextIdentity,
        policy: FontPolicy,
    ) -> Result<Self, FontContextError> {
        Ok(Self {
            identity,
            state: Mutex::new(FontContextState {
                snapshot: Arc::new(FontContextSnapshot {
                    revision: FontContextRevision::INITIAL,
                    policy,
                    catalog: Arc::new(FontCatalog::empty(identity)),
                }),
            }),
        })
    }

    /// 当前上下文身份。
    pub fn identity(&self) -> FontContextIdentity {
        self.identity
    }

    /// 当前 revision。
    pub fn revision(&self) -> FontContextRevision {
        self.lock_state().snapshot.revision
    }

    /// 当前上下文级策略。
    pub fn policy(&self) -> FontPolicy {
        self.lock_state().snapshot.policy.clone()
    }

    /// 当前不可变字体目录快照。
    pub fn catalog(&self) -> Arc<FontCatalog> {
        Arc::clone(&self.lock_state().snapshot.catalog)
    }

    /// 一次性取得一致的 revision / policy / catalog 快照。
    pub fn snapshot(&self) -> FontContextSnapshot {
        (*self.lock_state().snapshot).clone()
    }

    /// 组合 `(FontContextIdentity, FontContextRevision)` 得到的不可变 generation。
    ///
    /// 这是 UI 缓存使用的身份投影，不是另一个独立分配器。
    pub fn generation(&self) -> FontGeneration {
        let state = self.lock_state();
        FontGeneration::from_parts(self.identity.get(), state.snapshot.revision.get())
            .expect("FontContext invariants guarantee non-zero identity and revision")
    }

    /// 递增 revision 并返回新值。
    ///
    /// 溢出时返回 [`FontContextError::RevisionExhausted`]；旧 revision 保持不变。
    pub fn bump_revision(&self) -> Result<FontContextRevision, FontContextError> {
        let mut state = self.lock_state();
        let current = Arc::clone(&state.snapshot);
        let next = current.revision.checked_next()?;
        state.snapshot = Arc::new(FontContextSnapshot {
            revision: next,
            policy: current.policy.clone(),
            catalog: Arc::clone(&current.catalog),
        });
        Ok(next)
    }

    /// 更新上下文级策略；仅当策略实际变化时递增 revision。
    ///
    /// 策略相同返回当前 revision（不递增）。溢出时返回错误且旧策略与旧
    /// revision 均保持不变。
    pub fn set_policy(&self, policy: FontPolicy) -> Result<FontContextRevision, FontContextError> {
        let mut state = self.lock_state();
        let current = Arc::clone(&state.snapshot);
        if current.policy == policy {
            return Ok(current.revision);
        }
        let next = current.revision.checked_next()?;
        state.snapshot = Arc::new(FontContextSnapshot {
            revision: next,
            policy,
            catalog: Arc::clone(&current.catalog),
        });
        Ok(next)
    }

    /// 原子替换上下文目录。
    ///
    /// catalog 的构建与校验发生在调用之前。本方法只验证上下文归属、检查 revision
    /// 是否可递增，然后一次发布新 snapshot。内容与当前 catalog 实质相同时保留
    /// 当前 snapshot 与 revision；任一步失败时旧 catalog、policy 与 revision 均不变。
    pub fn replace_catalog(
        &self,
        catalog: FontCatalog,
    ) -> Result<FontContextRevision, FontContextError> {
        if catalog.context() != self.identity {
            return Err(FontContextError::CatalogContextMismatch);
        }
        let mut state = self.lock_state();
        let current = Arc::clone(&state.snapshot);
        if *current.catalog == catalog {
            return Ok(current.revision);
        }
        let next = current.revision.checked_next()?;
        state.snapshot = Arc::new(FontContextSnapshot {
            revision: next,
            policy: current.policy.clone(),
            catalog: Arc::new(catalog),
        });
        Ok(next)
    }

    /// 预构造“恰好递增一次 revision”的目录替换快照。
    ///
    /// 供需要在发布 catalog 前先用候选目录构造并验证字体引擎的调用方使用。
    /// 真正的 [`Self::replace_catalog`]（或在 catalog 未变时显式
    /// [`Self::bump_revision`]）随后必须恰好消耗这一 revision；本方法不修改
    /// 当前上下文状态。
    #[doc(hidden)]
    pub fn preview_catalog_replacement(
        &self,
        catalog: FontCatalog,
    ) -> Result<FontContextSnapshot, FontContextError> {
        if catalog.context() != self.identity {
            return Err(FontContextError::CatalogContextMismatch);
        }
        let state = self.lock_state();
        let current = &state.snapshot;
        let revision = current.revision.checked_next()?;
        Ok(FontContextSnapshot {
            revision,
            policy: current.policy.clone(),
            catalog: Arc::new(catalog),
        })
    }

    /// 从当前目录原子删除一个字体资源。
    ///
    /// 资源不存在时保持当前 snapshot 与 revision；存在时发布不含该资源的
    /// 新 catalog 并递增 revision。失败时旧 catalog 与 revision 均不变。
    pub fn remove_resource(
        &self,
        resource: FontResourceId,
    ) -> Result<FontContextRevision, FontContextError> {
        let mut state = self.lock_state();
        let current = Arc::clone(&state.snapshot);
        let next_catalog = current.catalog.without_resource(resource);
        if next_catalog == *current.catalog {
            return Ok(current.revision);
        }
        let next = current.revision.checked_next()?;
        state.snapshot = Arc::new(FontContextSnapshot {
            revision: next,
            policy: current.policy.clone(),
            catalog: Arc::new(next_catalog),
        });
        Ok(next)
    }

    /// 使用当前 snapshot 的 catalog 与 policy 解析字体请求。
    pub fn resolve_font(
        &self,
        family: &FontFamily,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
    ) -> Result<ResolvedFont, FontResolveError> {
        let snapshot = self.snapshot();
        FontResolver::new(snapshot.catalog().as_ref(), snapshot.policy())
            .resolve(family, weight, style, stretch)
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, FontContextState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[cfg(test)]
    fn with_revision_for_test(
        identity: FontContextIdentity,
        revision: FontContextRevision,
        policy: FontPolicy,
    ) -> Self {
        Self {
            identity,
            state: Mutex::new(FontContextState {
                snapshot: Arc::new(FontContextSnapshot {
                    revision,
                    policy,
                    catalog: Arc::new(FontCatalog::empty(identity)),
                }),
            }),
        }
    }
}

impl Default for FontContext {
    fn default() -> Self {
        Self::new().expect("font context identity space exhausted")
    }
}

// ---------------------------------------------------------------------------
// Faces, variations, resolved fonts, locator
// ---------------------------------------------------------------------------

/// 字体变体轴键（OpenType variation axes）。
///
/// 轴按 tag 排序、去重；`f32` 以位模式保存以获得稳定的 `Eq` / `Hash` /
/// `PartialEq`。非空键由 [`FaceSlot`] 按 face 的 `fvar` 轴范围验证后实例化。
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VariationKey {
    axes: Arc<[(u32, u32)]>,
}

impl VariationKey {
    /// 从 `(tag, value)` 构造；最后一个同 tag 值生效，非有限值被忽略。
    pub fn new(axes: impl IntoIterator<Item = ([u8; 4], f32)>) -> Self {
        let mut sorted = std::collections::BTreeMap::new();
        for (tag, value) in axes {
            if value.is_finite() {
                sorted.insert(u32::from_be_bytes(tag), value.to_bits());
            }
        }
        Self {
            axes: sorted.into_iter().collect::<Vec<_>>().into(),
        }
    }

    /// 空变体集合（非 variable font 的默认）。
    pub fn empty() -> Self {
        Self::default()
    }

    /// 变体轴数量。
    pub fn len(&self) -> usize {
        self.axes.len()
    }

    /// 是否没有变体轴。
    pub fn is_empty(&self) -> bool {
        self.axes.is_empty()
    }

    /// 按 tag 升序遍历 `(tag, value)`。
    pub fn iter(&self) -> impl Iterator<Item = ([u8; 4], f32)> + '_ {
        self.axes
            .iter()
            .map(|(tag, bits)| (tag.to_be_bytes(), f32::from_bits(*bits)))
    }
}

/// 精确描述一个可供 shaping / rasterization 使用的字体 face。
///
/// `context` 标识字体上下文，`resource` 标识不可变资源快照，`face_index` 是
/// TTC/OTC collection 内的 face 序号（不是 fallback chain 序号，也不是
/// [`crate::GlyphKey::face`] 的语义）。
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResolvedFaceId {
    context: FontContextIdentity,
    resource: FontResourceId,
    face_index: u32,
    variation: VariationKey,
}

impl ResolvedFaceId {
    /// 构造 face identity。
    pub fn new(
        context: FontContextIdentity,
        resource: FontResourceId,
        face_index: u32,
        variation: VariationKey,
    ) -> Self {
        Self {
            context,
            resource,
            face_index,
            variation,
        }
    }

    /// 所属字体上下文。
    pub fn context(&self) -> FontContextIdentity {
        self.context
    }

    /// 所属字体资源。
    pub fn resource(&self) -> FontResourceId {
        self.resource
    }

    /// TTC/OTC collection 内的 face 序号。
    pub fn face_index(&self) -> u32 {
        self.face_index
    }

    /// 变体轴。
    pub fn variation(&self) -> &VariationKey {
        &self.variation
    }
}

/// 构造或验证 [`FaceSlot`] 失败。
#[doc(hidden)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FaceSlotError {
    /// 字体字节损坏或无法解析。
    InvalidData(String),
    /// 请求的 collection face index 不存在。
    InvalidFaceIndex {
        /// 请求的 face index。
        face_index: u32,
        /// 容器声明的 face 数量；`None` 表示不是 collection。
        face_count: Option<u32>,
    },
    /// face 没有可用的变体坐标，或解析器不能为该 face 应用请求的 variation。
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
    /// face 不属于目标字体上下文。
    ContextMismatch,
    /// 回退链已用尽 `GlyphKey.face` 的 `u16` 索引空间（最多 65,536 个面）。
    FaceChainExhausted,
    /// 资源身份分配失败。
    Resource(FontContextError),
}

impl fmt::Display for FaceSlotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidData(message) => write!(f, "invalid font data: {message}"),
            Self::InvalidFaceIndex {
                face_index,
                face_count,
            } => match face_count {
                Some(count) => write!(
                    f,
                    "font face index {face_index} is out of range for a collection with {count} faces"
                ),
                None => write!(f, "font face index {face_index} requires a font collection"),
            },
            Self::VariationUnsupported => {
                f.write_str("font face variation coordinates are unsupported")
            }
            Self::UnknownVariationAxis(axis) => {
                write!(f, "font face has no variation axis '{}'", axis_label(axis))
            }
            Self::VariationOutOfRange {
                axis,
                value_bits,
                min_bits,
                max_bits,
            } => write!(
                f,
                "variation axis '{}' value {} is outside [{}, {}]",
                axis_label(axis),
                f32::from_bits(*value_bits),
                f32::from_bits(*min_bits),
                f32::from_bits(*max_bits)
            ),
            Self::ContextMismatch => f.write_str("font face belongs to another context"),
            Self::FaceChainExhausted => {
                f.write_str("font face chain exhausted (maximum 65536 faces)")
            }
            Self::Resource(error) => write!(f, "font resource identity failed: {error}"),
        }
    }
}

/// 把 4 字节轴 tag 渲染成可读文本（非 ASCII 字节用转义）。
fn axis_label(tag: &[u8; 4]) -> String {
    if tag
        .iter()
        .all(|byte| byte.is_ascii_graphic() || *byte == b' ')
    {
        String::from_utf8_lossy(tag).into_owned()
    } else {
        format!("{tag:02X?}")
    }
}

const MAX_VARIATION_AXES: usize = 64;

/// 验证 variation 键能绑定到该 face 的 `fvar` 轴。
///
/// 空键始终合法。非空键要求 face 是 variable font、每个 tag 都在 `fvar`
/// 中声明，且值落在该轴的 `[min, max]` 内；否则 fail closed，不做 clamp。
pub(crate) fn validate_variation(
    face: &ttf_parser::Face<'_>,
    variation: &VariationKey,
) -> Result<(), FaceSlotError> {
    if variation.is_empty() {
        return Ok(());
    }
    if !face.is_variable() {
        return Err(FaceSlotError::VariationUnsupported);
    }
    let axes = face.variation_axes();
    if usize::from(axes.len()) >= MAX_VARIATION_AXES {
        return Err(FaceSlotError::VariationUnsupported);
    }
    for (bytes, value) in variation.iter() {
        let tag = ttf_parser::Tag::from_bytes(&bytes);
        let Some(axis) = axes.into_iter().find(|axis| axis.tag == tag) else {
            return Err(FaceSlotError::UnknownVariationAxis(bytes));
        };
        if !value.is_finite() || value < axis.min_value || value > axis.max_value {
            return Err(FaceSlotError::VariationOutOfRange {
                axis: bytes,
                value_bits: value.to_bits(),
                min_bits: axis.min_value.to_bits(),
                max_bits: axis.max_value.to_bits(),
            });
        }
    }
    Ok(())
}

/// 验证并把 variation 键写入 `ttf-parser` face 的归一化坐标。
///
/// 调用方必须先持有真实字体字节；坐标只影响该 `Face` 实例，不改变资源。
pub(crate) fn apply_variation(
    face: &mut ttf_parser::Face<'_>,
    variation: &VariationKey,
) -> Result<(), FaceSlotError> {
    validate_variation(face, variation)?;
    for (bytes, value) in variation.iter() {
        if face
            .set_variation(ttf_parser::Tag::from_bytes(&bytes), value)
            .is_none()
        {
            return Err(FaceSlotError::VariationUnsupported);
        }
    }
    Ok(())
}

const FVAR_HEADER_SIZE: usize = 16;
const FVAR_AXIS_RECORD_SIZE: usize = 20;
const FVAR_INSTANCE_HEADER_SIZE: usize = 4;
const MAX_NAMED_INSTANCES: u16 = 1024;
const MAX_NAMED_INSTANCE_NAME_BYTES: usize = 4096;

/// `ttf-parser 0.25` 只公开 `fvar` 轴，不公开命名实例记录；这里补一个只在本
/// crate 内使用的有界读取层。实例保持 `fvar` 记录顺序，索引与原始记录一致。
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NamedInstance {
    index: u16,
    name: Option<String>,
    variation: VariationKey,
}

#[allow(dead_code)]
impl NamedInstance {
    pub(crate) fn index(&self) -> u16 {
        self.index
    }

    pub(crate) fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    pub(crate) fn variation(&self) -> &VariationKey {
        &self.variation
    }
}

/// 命名实例读取失败。所有解析步骤均在返回错误时停止，不向调用方暴露部分状态。
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NamedInstanceError {
    NotVariable,
    OutOfRange {
        instance_index: u16,
        instance_count: u16,
    },
    InvalidData(&'static str),
    TooManyInstances {
        count: u16,
        max: u16,
    },
    NameTooLong {
        name_id: u16,
        length: usize,
        max: usize,
    },
}

fn fvar_u16(
    data: &[u8],
    offset: usize,
    truncated: &'static str,
) -> Result<u16, NamedInstanceError> {
    let end = offset
        .checked_add(2)
        .ok_or(NamedInstanceError::InvalidData(truncated))?;
    let bytes: [u8; 2] = data
        .get(offset..end)
        .ok_or(NamedInstanceError::InvalidData(truncated))?
        .try_into()
        .map_err(|_| NamedInstanceError::InvalidData(truncated))?;
    Ok(u16::from_be_bytes(bytes))
}

fn fvar_u32(
    data: &[u8],
    offset: usize,
    truncated: &'static str,
) -> Result<u32, NamedInstanceError> {
    let end = offset
        .checked_add(4)
        .ok_or(NamedInstanceError::InvalidData(truncated))?;
    let bytes: [u8; 4] = data
        .get(offset..end)
        .ok_or(NamedInstanceError::InvalidData(truncated))?
        .try_into()
        .map_err(|_| NamedInstanceError::InvalidData(truncated))?;
    Ok(u32::from_be_bytes(bytes))
}

fn fvar_fixed(data: &[u8], offset: usize) -> Result<f32, NamedInstanceError> {
    let raw = fvar_u32(data, offset, "truncated fvar instance coordinates")? as i32;
    Ok(raw as f32 / 65536.0)
}

fn named_instance_name(
    face: &ttf_parser::Face<'_>,
    name_id: u16,
) -> Result<Option<String>, NamedInstanceError> {
    let mut best: Option<((u8, u8), String)> = None;
    for name in face.names() {
        if name.name_id != name_id || !name.is_unicode() {
            continue;
        }
        let platform_rank = match name.platform_id {
            ttf_parser::name::PlatformId::Windows => 0,
            ttf_parser::name::PlatformId::Unicode => 1,
            _ => continue,
        };
        let language_rank = u8::from(name.language() != ttf_parser::Language::English_UnitedStates);
        let rank = (platform_rank, language_rank);
        if best
            .as_ref()
            .is_some_and(|(best_rank, _)| rank >= *best_rank)
        {
            continue;
        }
        if name.name.len() > MAX_NAMED_INSTANCE_NAME_BYTES {
            return Err(NamedInstanceError::NameTooLong {
                name_id,
                length: name.name.len(),
                max: MAX_NAMED_INSTANCE_NAME_BYTES,
            });
        }
        let Some(value) = name.to_string() else {
            continue;
        };
        let complete = rank == (0, 0);
        best = Some((rank, value));
        if complete {
            break;
        }
    }
    Ok(best.map(|(_, value)| value))
}

/// 枚举字体的 `fvar` 命名实例。
///
/// `ttf-parser 0.25` 没有命名实例 API，因此这里直接读取原始 `fvar` 表；所有
/// 偏移、长度与乘法均 checked，记录数和名称长度有上限。名称优先使用
/// Windows/Unicode 英文记录；同名重复记录按 `name` 表顺序稳定选择，非法
/// UTF-16 记录会被跳过。实例本身按原始顺序返回，不做去重。
#[allow(dead_code)]
pub(crate) fn named_instances(
    face: &ttf_parser::Face<'_>,
) -> Result<Vec<NamedInstance>, NamedInstanceError> {
    if !face.is_variable() {
        return Err(NamedInstanceError::NotVariable);
    }
    let fvar = face
        .raw_face()
        .table(ttf_parser::Tag::from_bytes(b"fvar"))
        .ok_or(NamedInstanceError::InvalidData("missing fvar table"))?;
    if fvar.len() < FVAR_HEADER_SIZE {
        return Err(NamedInstanceError::InvalidData("truncated fvar header"));
    }
    if fvar_u32(fvar, 0, "truncated fvar header")? != 0x0001_0000 {
        return Err(NamedInstanceError::InvalidData("unsupported fvar version"));
    }
    let axis_offset = usize::from(fvar_u16(fvar, 4, "truncated fvar header")?);
    let axis_count = fvar_u16(fvar, 8, "truncated fvar header")?;
    let axis_size = usize::from(fvar_u16(fvar, 10, "truncated fvar header")?);
    let instance_count = fvar_u16(fvar, 12, "truncated fvar header")?;
    let instance_size = usize::from(fvar_u16(fvar, 14, "truncated fvar header")?);
    if axis_count == 0 {
        return Err(NamedInstanceError::NotVariable);
    }
    if axis_offset < FVAR_HEADER_SIZE {
        return Err(NamedInstanceError::InvalidData(
            "fvar axis records overlap header",
        ));
    }
    if usize::from(axis_count) >= MAX_VARIATION_AXES {
        return Err(NamedInstanceError::InvalidData(
            "fvar axis count exceeds parser limit",
        ));
    }
    if axis_size != FVAR_AXIS_RECORD_SIZE {
        return Err(NamedInstanceError::InvalidData(
            "unsupported fvar axis record size",
        ));
    }
    if instance_count > MAX_NAMED_INSTANCES {
        return Err(NamedInstanceError::TooManyInstances {
            count: instance_count,
            max: MAX_NAMED_INSTANCES,
        });
    }
    let axis_bytes = usize::from(axis_count)
        .checked_mul(axis_size)
        .ok_or(NamedInstanceError::InvalidData("fvar axis size overflow"))?;
    let instance_start = axis_offset
        .checked_add(axis_bytes)
        .ok_or(NamedInstanceError::InvalidData("fvar axis offset overflow"))?;
    if instance_start > fvar.len() {
        return Err(NamedInstanceError::InvalidData(
            "fvar axis records exceed table",
        ));
    }
    let axes: Vec<_> = face.variation_axes().into_iter().collect();
    if axes.len() != usize::from(axis_count) {
        return Err(NamedInstanceError::InvalidData(
            "fvar axis count does not match parser",
        ));
    }
    let mut seen_tags = std::collections::BTreeSet::new();
    for axis in &axes {
        if !seen_tags.insert(axis.tag.to_bytes()) {
            return Err(NamedInstanceError::InvalidData("duplicate fvar axis tag"));
        }
    }
    if instance_count == 0 {
        return Ok(Vec::new());
    }
    let required_instance_size = FVAR_INSTANCE_HEADER_SIZE
        .checked_add(usize::from(axis_count).checked_mul(4).ok_or(
            NamedInstanceError::InvalidData("fvar instance coordinate size overflow"),
        )?)
        .ok_or(NamedInstanceError::InvalidData(
            "fvar instance record size overflow",
        ))?;
    if instance_size < required_instance_size {
        return Err(NamedInstanceError::InvalidData(
            "fvar instance record is too small",
        ));
    }
    let instance_bytes = instance_size
        .checked_mul(usize::from(instance_count))
        .ok_or(NamedInstanceError::InvalidData(
            "fvar instance size overflow",
        ))?;
    let instance_end =
        instance_start
            .checked_add(instance_bytes)
            .ok_or(NamedInstanceError::InvalidData(
                "fvar instance offset overflow",
            ))?;
    if instance_end > fvar.len() {
        return Err(NamedInstanceError::InvalidData(
            "fvar instance records exceed table",
        ));
    }
    let instance_size_with_postscript =
        required_instance_size
            .checked_add(2)
            .ok_or(NamedInstanceError::InvalidData(
                "fvar postscript name offset overflow",
            ))?;
    let mut instances = Vec::with_capacity(usize::from(instance_count));
    for index in 0..instance_count {
        let record_offset = instance_start
            .checked_add(usize::from(index).checked_mul(instance_size).ok_or(
                NamedInstanceError::InvalidData("fvar instance record offset overflow"),
            )?)
            .ok_or(NamedInstanceError::InvalidData(
                "fvar instance record offset overflow",
            ))?;
        let subfamily_name_id = fvar_u16(fvar, record_offset, "truncated fvar instance record")?;
        let coordinate_start = record_offset.checked_add(FVAR_INSTANCE_HEADER_SIZE).ok_or(
            NamedInstanceError::InvalidData("fvar instance coordinate offset overflow"),
        )?;
        let mut coordinates = Vec::with_capacity(axes.len());
        for (axis_index, axis) in axes.iter().enumerate() {
            let coordinate_offset =
                coordinate_start
                    .checked_add(axis_index.checked_mul(4).ok_or(
                        NamedInstanceError::InvalidData("fvar instance coordinate offset overflow"),
                    )?)
                    .ok_or(NamedInstanceError::InvalidData(
                        "fvar instance coordinate offset overflow",
                    ))?;
            coordinates.push((axis.tag.to_bytes(), fvar_fixed(fvar, coordinate_offset)?));
        }
        let variation = VariationKey::new(coordinates);
        validate_variation(face, &variation).map_err(|_| {
            NamedInstanceError::InvalidData("named instance coordinates are invalid")
        })?;
        let postscript_name_id = if instance_size >= instance_size_with_postscript {
            Some(fvar_u16(
                fvar,
                record_offset.checked_add(required_instance_size).ok_or(
                    NamedInstanceError::InvalidData("fvar postscript name offset overflow"),
                )?,
                "truncated fvar postscript name id",
            )?)
        } else {
            None
        };
        let name = match named_instance_name(face, subfamily_name_id)? {
            Some(name) => Some(name),
            None => match postscript_name_id {
                Some(name_id) => named_instance_name(face, name_id)?,
                None => None,
            },
        };
        instances.push(NamedInstance {
            index,
            name,
            variation,
        });
    }
    Ok(instances)
}

/// 将命名实例索引转换成 [`VariationKey`]，仍交由 [`FaceSlot`] 按 `fvar` 轴验证。
///
/// 非可变字体、损坏的 `fvar` 或越界索引均返回错误；不会回退到默认实例，也不会
/// 改变显式任意轴 `VariationKey` 的既有行为。
#[allow(dead_code)]
pub(crate) fn named_instance_variation_key(
    face: &ttf_parser::Face<'_>,
    instance_index: u16,
) -> Result<VariationKey, NamedInstanceError> {
    let instances = named_instances(face)?;
    let instance_count = u16::try_from(instances.len())
        .map_err(|_| NamedInstanceError::InvalidData("named instance count overflow"))?;
    let Some(instance) = instances.get(usize::from(instance_index)) else {
        return Err(NamedInstanceError::OutOfRange {
            instance_index,
            instance_count,
        });
    };
    Ok(instance.variation().clone())
}

impl std::error::Error for FaceSlotError {}

impl From<FontContextError> for FaceSlotError {
    fn from(value: FontContextError) -> Self {
        Self::Resource(value)
    }
}

/// 字体资源来源。
///
/// 来源只描述字体如何进入目录，不参与 [`ResolvedFaceId`] 的身份计算；
/// 同一份字节从不同来源加载时仍是不同资源快照，但来源变化会改变目录的
/// 解析与缓存语义，因此进入 [`FontCatalog`] 相等性判断。同一 family、weight、
/// style 与 stretch 下，解析优先级为 `ExplicitBytes > AppPrivate > System`。
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FontSource {
    /// 平台系统字体目录中的字体。
    System,
    /// 应用私有字体目录中的字体。
    AppPrivate,
    /// 调用方显式注册的字体字节。
    ExplicitBytes,
}

fn font_stretch_from_width(width: ttf_parser::Width) -> FontStretch {
    FontStretch::new(width.to_number()).unwrap_or(FontStretch::NORMAL)
}

/// 一个已经验证过的字体 face：完整资源字节、collection face index 与同源度量。
///
/// `data` 始终是完整字体资源（TTC/OTC 保留整个 collection）；`id.face_index`
/// 指定 shaping 与 rasterization 必须共同使用的 face。不得从 family 名称重新
/// 查询系统字体，也不得把 fallback slot 序号写进 `face_index`。
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct FaceSlot {
    id: ResolvedFaceId,
    resource: Arc<FontResourceSnapshot>,
    metrics: RawFontMetrics,
    stretch: FontStretch,
}

impl FaceSlot {
    /// 从拥有的字节构造 face slot；独立加载会分配新的 resource ID。
    pub fn from_bytes(
        context: FontContextIdentity,
        data: Vec<u8>,
        face_index: u32,
        variation: VariationKey,
    ) -> Result<Self, FaceSlotError> {
        let resource = Arc::new(FontResourceSnapshot::from_bytes(data)?);
        Self::from_resource(context, resource, face_index, variation)
    }

    /// 从已共享的资源快照构造 face slot。
    pub fn from_resource(
        context: FontContextIdentity,
        resource: Arc<FontResourceSnapshot>,
        face_index: u32,
        variation: VariationKey,
    ) -> Result<Self, FaceSlotError> {
        let data = resource.data();
        let face_count = ttf_parser::fonts_in_collection(data);
        if face_index > 0 && face_count.is_none() {
            return Err(FaceSlotError::InvalidFaceIndex {
                face_index,
                face_count: None,
            });
        }
        if let Some(count) = face_count {
            if face_index >= count {
                return Err(FaceSlotError::InvalidFaceIndex {
                    face_index,
                    face_count: Some(count),
                });
            }
        }
        let mut face = ttf_parser::Face::parse(data, face_index)
            .map_err(|error| FaceSlotError::InvalidData(error.to_string()))?;
        // 变体实例必须先绑定到 face，再读取度量：`ttf-parser` 的 ascender /
        // descender / line_gap 会按 MVAR 应用当前坐标。轴的合法性在这里
        // fail closed，绝不 clamp 后继续。
        apply_variation(&mut face, &variation)?;
        Ok(Self::from_parsed_face(
            context, &resource, face_index, variation, &face,
        ))
    }

    fn from_parsed_face(
        context: FontContextIdentity,
        resource: &Arc<FontResourceSnapshot>,
        face_index: u32,
        variation: VariationKey,
        face: &ttf_parser::Face<'_>,
    ) -> Self {
        let descent = face
            .typographic_descender()
            .map(i32::from)
            .unwrap_or_else(|| i32::from(face.descender()));
        let metrics = RawFontMetrics::new(
            f32::from(face.ascender()),
            descent as f32,
            f32::from(face.line_gap()),
            face.units_per_em(),
        );
        let stretch = catalog_stretch(face, &variation);
        let id = ResolvedFaceId::new(context, resource.id(), face_index, variation);
        Self {
            id,
            resource: Arc::clone(resource),
            metrics,
            stretch,
        }
    }

    /// 展开此 face 的 `fvar` 命名实例。
    ///
    /// 非 variable font 或没有命名实例时返回空列表。每个返回的 slot 复用
    /// 同一资源快照、上下文与 collection face index，只改变已由 `fvar`
    /// 验证的 `VariationKey` 和对应实例度量。命名实例表损坏、名称超限或轴
    /// 无法应用时 fail closed 返回错误，不返回部分列表。
    #[doc(hidden)]
    pub fn named_instance_slots(&self) -> Result<Vec<Self>, FaceSlotError> {
        let data = self.resource.data();
        let mut face = ttf_parser::Face::parse(data.as_ref(), self.face_index())
            .map_err(|error| FaceSlotError::InvalidData(error.to_string()))?;
        if !face.is_variable() {
            return Ok(Vec::new());
        }
        let axes: Vec<_> = face.variation_axes().into_iter().collect();
        let instances = named_instances(&face).map_err(|error| {
            FaceSlotError::InvalidData(format!("named instance metadata is invalid: {error:?}"))
        })?;
        let mut slots = Vec::with_capacity(instances.len());
        for instance in instances {
            let variation = instance.variation().clone();
            // 每次展开前先恢复所有轴默认值，避免运行时解析器状态把上一个
            // 实例的坐标泄漏到下一个实例。
            for axis in &axes {
                face.set_variation(axis.tag, axis.def_value)
                    .ok_or(FaceSlotError::VariationUnsupported)?;
            }
            apply_variation(&mut face, &variation)?;
            slots.push(Self::from_parsed_face(
                self.id.context(),
                &self.resource,
                self.face_index(),
                variation,
                &face,
            ));
        }
        Ok(slots)
    }

    /// 把 `wght` 轴坐标映射为最近整数 [`FontWeight`]。
    ///
    /// 没有 `wght` 轴、值非有限或超出 `1..=1000` 时返回 `None`；不会 clamp。
    /// 该投影只供 locator 为命名实例生成 catalog 元数据，不改变
    /// [`ResolvedFaceId`] 中保存的精确浮点轴值。
    #[doc(hidden)]
    pub fn variation_weight(&self) -> Option<FontWeight> {
        font_weight_for_variation(self.id.variation())
    }

    /// 把 `ital` / `slnt` 轴映射为目录样式类别。
    ///
    /// `ital >= 0.5` 映射为 [`FontStyle::Italic`]；否则负 `slnt` 映射为
    /// [`FontStyle::Oblique`]，声明了样式轴但为直立时返回 `Normal`。没有
    /// 样式轴时返回 `None`，由 locator 保留平台发现层给出的样式。
    #[doc(hidden)]
    pub fn variation_style(&self) -> Option<FontStyle> {
        font_style_for_variation(self.id.variation())
    }

    /// 返回空 variation（默认实例）下 `ital` / `slnt` 轴的样式投影。
    ///
    /// 与 [`Self::default_variation_weight`] 一样，该方法只对基础 face 的默认
    /// 轴状态有意义；没有样式轴、字体损坏时返回 `None`，由平台 locator 保留
    /// 发现层给出的样式。平台 locator 用它校正默认 face 的样式元数据，避免
    /// 把 DirectWrite 枚举出的命名实例样式错配给未绑定坐标的默认 face。
    #[doc(hidden)]
    pub fn default_variation_style(&self) -> Option<FontStyle> {
        let data = self.resource.data();
        let face = ttf_parser::Face::parse(data.as_ref(), self.face_index()).ok()?;
        if !face.is_variable() {
            return None;
        }
        let mut italic = None;
        let mut slant = None;
        for axis in face.variation_axes() {
            let tag = axis.tag.to_bytes();
            if tag == *b"ital" {
                italic = Some(axis.def_value);
            } else if tag == *b"slnt" {
                slant = Some(axis.def_value);
            }
        }
        font_style_for_axis_values(italic, slant)
    }

    /// 返回空 variation（默认实例）下 `wght` 轴的整数字重投影。
    ///
    /// 该方法只对基础 face 的默认轴状态有意义；没有 `wght` 轴、字体损坏或
    /// 默认值超出 `1..=1000` 时返回 `None`，不 clamp。平台 locator 用它为
    /// 默认空 `VariationKey` 槽校正元数据，避免把平台枚举出的命名实例字重
    /// 错配给未绑定坐标的默认 face。
    #[doc(hidden)]
    pub fn default_variation_weight(&self) -> Option<FontWeight> {
        let data = self.resource.data();
        let face = ttf_parser::Face::parse(data.as_ref(), self.face_index()).ok()?;
        if !face.is_variable() {
            return None;
        }
        let axis = face
            .variation_axes()
            .into_iter()
            .find(|axis| axis.tag.to_bytes() == *b"wght")?;
        font_weight_from_axis_value(axis.def_value)
    }

    /// 精确的上下文 + 资源 + collection face + variation identity。
    pub fn id(&self) -> &ResolvedFaceId {
        &self.id
    }

    /// 完整字体资源字节。
    pub fn data(&self) -> &Arc<[u8]> {
        self.resource.data()
    }

    /// 来源资源快照。
    pub fn resource(&self) -> &Arc<FontResourceSnapshot> {
        &self.resource
    }

    /// 与 `data` + `id.face_index` 同源解析出的原始字体度量。
    pub fn metrics(&self) -> RawFontMetrics {
        self.metrics
    }

    /// collection face index。
    pub fn face_index(&self) -> u32 {
        self.id.face_index()
    }

    /// 该 face 声明的 OpenType 宽度类别。
    pub fn stretch(&self) -> FontStretch {
        self.stretch
    }

    /// 复制同一资源快照、face index 与已验证度量，但改绑到另一个字体上下文。
    ///
    /// 用于 backend 把自己的 `FontContextIdentity` 采纳为引擎内 face 身份；
    /// 不重新解析或复制字体字节。
    #[doc(hidden)]
    pub fn with_context(&self, context: FontContextIdentity) -> Self {
        Self {
            id: ResolvedFaceId::new(
                context,
                self.id.resource(),
                self.id.face_index(),
                self.id.variation().clone(),
            ),
            resource: Arc::clone(&self.resource),
            metrics: self.metrics,
            stretch: self.stretch,
        }
    }
}

fn font_weight_for_variation(variation: &VariationKey) -> Option<FontWeight> {
    let (_, value) = variation.iter().find(|(tag, _)| *tag == *b"wght")?;
    font_weight_from_axis_value(value)
}

fn font_weight_from_axis_value(value: f32) -> Option<FontWeight> {
    if !value.is_finite() || !(1.0..=1000.0).contains(&value) {
        return None;
    }
    let rounded = value.round();
    FontWeight::new(rounded as u16)
}

fn font_style_for_variation(variation: &VariationKey) -> Option<FontStyle> {
    let mut italic = None;
    let mut slant = None;
    for (tag, value) in variation.iter() {
        if tag == *b"ital" {
            italic = Some(value);
        } else if tag == *b"slnt" {
            slant = Some(value);
        }
    }
    font_style_for_axis_values(italic, slant)
}

fn font_style_for_axis_values(italic: Option<f32>, slant: Option<f32>) -> Option<FontStyle> {
    if italic.is_none() && slant.is_none() {
        return None;
    }
    if italic.is_some_and(|value| value.is_finite() && value >= 0.5) {
        return Some(FontStyle::Italic);
    }
    if slant.is_some_and(|value| value.is_finite() && value < 0.0) {
        return Some(FontStyle::Oblique);
    }
    Some(FontStyle::Normal)
}

fn font_stretch_for_wdth(value: f32) -> Option<FontStretch> {
    const CLASSES: [(f32, FontStretch); 9] = [
        (50.0, FontStretch::ULTRA_CONDENSED),
        (62.5, FontStretch::EXTRA_CONDENSED),
        (75.0, FontStretch::CONDENSED),
        (87.5, FontStretch::SEMI_CONDENSED),
        (100.0, FontStretch::NORMAL),
        (112.5, FontStretch::SEMI_EXPANDED),
        (125.0, FontStretch::EXPANDED),
        (150.0, FontStretch::EXTRA_EXPANDED),
        (200.0, FontStretch::ULTRA_EXPANDED),
    ];
    if !value.is_finite() || value <= 0.0 {
        return None;
    }
    CLASSES
        .iter()
        .min_by(|(left, _), (right, _)| {
            (value - *left)
                .abs()
                .total_cmp(&(value - *right).abs())
                .then_with(|| left.total_cmp(right))
        })
        .map(|(_, stretch)| *stretch)
}

fn catalog_stretch(face: &ttf_parser::Face<'_>, variation: &VariationKey) -> FontStretch {
    if !face.is_variable() {
        return font_stretch_from_width(face.width());
    }
    let explicit = variation
        .iter()
        .find_map(|(tag, value)| (tag == *b"wdth").then_some(value));
    let default = face
        .variation_axes()
        .into_iter()
        .find(|axis| axis.tag.to_bytes() == *b"wdth")
        .map(|axis| axis.def_value);
    explicit
        .or(default)
        .and_then(font_stretch_for_wdth)
        .unwrap_or_else(|| font_stretch_from_width(face.width()))
}

/// catalog 构造失败。
#[doc(hidden)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FontCatalogError {
    /// face 的上下文与 catalog 上下文不同。
    ContextMismatch,
}

impl fmt::Display for FontCatalogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ContextMismatch => {
                f.write_str("font catalog face belongs to a different context")
            }
        }
    }
}

impl std::error::Error for FontCatalogError {}

#[derive(Clone, Debug)]
struct CatalogEntry {
    family: FontFamily,
    weight: FontWeight,
    style: FontStyle,
    stretch: FontStretch,
    source: FontSource,
    slot: Arc<FaceSlot>,
}

/// 以 [`ResolvedFaceId`] 为键的不可变 face 表。
///
/// 条目按完整 `ResolvedFaceId` 排序，查询不依赖哈希迭代顺序；它保持同一个
/// [`FaceSlot`] 的 `Arc`，因此 shaping 与 rasterization 可共享同一份 bytes 与
/// collection face index。
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct FaceTable {
    faces: Arc<[Arc<FaceSlot>]>,
}

impl FaceTable {
    fn from_faces(mut faces: Vec<Arc<FaceSlot>>) -> Self {
        faces.sort_by(|left, right| left.id().cmp(right.id()));
        faces.dedup_by(|left, right| left.id() == right.id());
        Self {
            faces: faces.into(),
        }
    }

    /// face 数量。
    pub fn len(&self) -> usize {
        self.faces.len()
    }

    /// 是否没有 face。
    pub fn is_empty(&self) -> bool {
        self.faces.is_empty()
    }

    /// 依稳定顺序遍历已知 face。
    pub fn iter(&self) -> impl Iterator<Item = &Arc<FaceSlot>> {
        self.faces.iter()
    }

    /// 按精确身份查 face。
    pub fn get(&self, id: &ResolvedFaceId) -> Option<&Arc<FaceSlot>> {
        self.faces
            .binary_search_by(|slot| slot.id().cmp(id))
            .ok()
            .map(|index| &self.faces[index])
    }
}

/// 不可变字体目录快照。
///
/// 目录只保存已经验证的 [`FaceSlot`]，并按显式、与枚举顺序无关的规则排序。
/// 候选优先级依次为 family 匹配等级、style 接近度、stretch 距离、较小 stretch、
/// weight 距离、较小 weight、source 优先级（`ExplicitBytes > AppPrivate > System`）、
/// collection face index、字体字节字典序、resource ID；resource ID 只在字节完全
/// 相同时作为进程内最终 tie-break。
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct FontCatalog {
    context: FontContextIdentity,
    entries: Arc<[CatalogEntry]>,
    face_table: FaceTable,
}

impl PartialEq for FontCatalog {
    fn eq(&self, other: &Self) -> bool {
        self.context == other.context
            && self.entries.len() == other.entries.len()
            && self
                .entries
                .iter()
                .zip(other.entries.iter())
                .all(|(left, right)| {
                    left.family == right.family
                        && left.weight == right.weight
                        && left.style == right.style
                        && left.stretch == right.stretch
                        && left.source == right.source
                        && left.slot.id() == right.slot.id()
                })
    }
}

impl Eq for FontCatalog {}

impl FontCatalog {
    /// 空目录。
    pub fn empty(context: FontContextIdentity) -> Self {
        Self {
            context,
            entries: Arc::from(Vec::new()),
            face_table: FaceTable::from_faces(Vec::new()),
        }
    }

    /// 开始构建同一上下文中的目录。
    pub fn builder(context: FontContextIdentity) -> FontCatalogBuilder {
        FontCatalogBuilder {
            context,
            entries: Vec::new(),
        }
    }

    /// 目录所属上下文。
    pub fn context(&self) -> FontContextIdentity {
        self.context
    }

    /// 目录中的 face 数量。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 目录是否为空。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 按 catalog 的稳定顺序遍历 face。
    pub fn faces(&self) -> impl Iterator<Item = &Arc<FaceSlot>> {
        self.entries.iter().map(|entry| &entry.slot)
    }

    /// catalog 的不可变 identity → face 表。
    pub fn face_table(&self) -> &FaceTable {
        &self.face_table
    }

    /// 按精确的 `ResolvedFaceId` 查找已收录 face。
    pub fn face(&self, id: &ResolvedFaceId) -> Option<&Arc<FaceSlot>> {
        self.face_table.get(id)
    }

    /// 按显式排序规则选择最匹配的 face。
    pub fn resolve(
        &self,
        family: &FontFamily,
        weight: FontWeight,
        style: FontStyle,
    ) -> Option<Arc<FaceSlot>> {
        self.resolve_with_stretch(family, weight, style, FontStretch::NORMAL)
    }

    /// 按显式排序规则选择最匹配的 face，并把宽度类别纳入匹配。
    pub fn resolve_with_stretch(
        &self,
        family: &FontFamily,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
    ) -> Option<Arc<FaceSlot>> {
        self.resolve_entry(family, weight, style, stretch)
            .map(|entry| Arc::clone(&entry.slot))
    }

    /// 返回移除指定资源后得到的新目录。
    ///
    /// 资源不存在时返回内容相同的目录；原目录保持不变。
    pub fn without_resource(&self, resource: FontResourceId) -> Self {
        let entries: Vec<_> = self
            .entries
            .iter()
            .filter(|entry| entry.slot.id().resource() != resource)
            .cloned()
            .collect();
        let face_table = FaceTable::from_faces(
            entries
                .iter()
                .map(|entry| Arc::clone(&entry.slot))
                .collect(),
        );
        Self {
            context: self.context,
            entries: Arc::from(entries),
            face_table,
        }
    }

    fn resolve_entry(
        &self,
        family: &FontFamily,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
    ) -> Option<&CatalogEntry> {
        type CandidateRank = (u8, u8, u16, u16, u32, u16, u8, u32);

        fn rank(
            entry: &CatalogEntry,
            family: &FontFamily,
            weight: FontWeight,
            style: FontStyle,
            stretch: FontStretch,
        ) -> Option<CandidateRank> {
            let family_rank = family_match_rank(&entry.family, family)?;
            let weight_distance =
                (i32::from(entry.weight.get()) - i32::from(weight.get())).unsigned_abs();
            let stretch_distance =
                (i32::from(entry.stretch.get()) - i32::from(stretch.get())).unsigned_abs() as u16;
            Some((
                family_rank,
                style_match_rank(entry.style, style),
                stretch_distance,
                entry.stretch.get(),
                weight_distance,
                entry.weight.get(),
                source_priority(entry.source),
                entry.slot.face_index(),
            ))
        }

        self.entries
            .iter()
            .filter(|entry| rank(entry, family, weight, style, stretch).is_some())
            .min_by(|left, right| {
                let left_rank =
                    rank(left, family, weight, style, stretch).expect("filtered candidate");
                let right_rank =
                    rank(right, family, weight, style, stretch).expect("filtered candidate");
                left_rank
                    .cmp(&right_rank)
                    .then_with(|| left.slot.data().as_ref().cmp(right.slot.data().as_ref()))
                    .then_with(|| left.slot.id().resource().cmp(&right.slot.id().resource()))
                    .then_with(|| left.slot.id().variation().cmp(right.slot.id().variation()))
            })
    }
}

/// 构建不可变 [`FontCatalog`]。
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct FontCatalogBuilder {
    context: FontContextIdentity,
    entries: Vec<CatalogEntry>,
}

impl FontCatalogBuilder {
    /// 添加一个已验证 face；face 必须属于同一上下文。
    pub fn add_face(
        &mut self,
        family: FontFamily,
        weight: FontWeight,
        style: FontStyle,
        slot: Arc<FaceSlot>,
    ) -> Result<(), FontCatalogError> {
        self.add_face_with_metadata(family, weight, style, FontSource::ExplicitBytes, slot)
            .map(|_| ())
    }

    /// 添加一个带来源元数据的已验证 face；宽度类别从 face 本身读取。
    pub fn add_face_with_metadata(
        &mut self,
        family: FontFamily,
        weight: FontWeight,
        style: FontStyle,
        source: FontSource,
        slot: Arc<FaceSlot>,
    ) -> Result<(), FontCatalogError> {
        if slot.id().context() != self.context {
            return Err(FontCatalogError::ContextMismatch);
        }
        let stretch = slot.stretch();
        self.entries.push(CatalogEntry {
            family,
            weight,
            style,
            stretch,
            source,
            slot,
        });
        Ok(())
    }

    /// 完成构建；face 按稳定的 catalog 顺序保存。
    pub fn build(mut self) -> FontCatalog {
        let face_table = FaceTable::from_faces(
            self.entries
                .iter()
                .map(|entry| Arc::clone(&entry.slot))
                .collect(),
        );
        self.entries.sort_by(|left, right| {
            left.family
                .as_str()
                .cmp(right.family.as_str())
                .then_with(|| style_order(left.style).cmp(&style_order(right.style)))
                .then_with(|| left.stretch.cmp(&right.stretch))
                .then_with(|| left.weight.cmp(&right.weight))
                .then_with(|| source_priority(left.source).cmp(&source_priority(right.source)))
                .then_with(|| left.slot.face_index().cmp(&right.slot.face_index()))
                .then_with(|| left.slot.data().as_ref().cmp(right.slot.data().as_ref()))
                .then_with(|| {
                    left.slot
                        .id()
                        .resource()
                        .get()
                        .cmp(&right.slot.id().resource().get())
                })
                .then_with(|| left.slot.id().variation().cmp(right.slot.id().variation()))
        });
        FontCatalog {
            context: self.context,
            entries: Arc::from(self.entries),
            face_table,
        }
    }
}

fn family_match_rank(candidate: &FontFamily, requested: &FontFamily) -> Option<u8> {
    if candidate == requested {
        Some(0)
    } else if candidate.as_str().eq_ignore_ascii_case(requested.as_str()) {
        Some(1)
    } else {
        None
    }
}

fn style_match_rank(candidate: FontStyle, requested: FontStyle) -> u8 {
    match (candidate, requested) {
        (FontStyle::Normal, FontStyle::Normal)
        | (FontStyle::Italic, FontStyle::Italic)
        | (FontStyle::Oblique, FontStyle::Oblique) => 0,
        (FontStyle::Italic, FontStyle::Oblique) | (FontStyle::Oblique, FontStyle::Italic) => 1,
        (FontStyle::Normal, _) => 2,
        (_, FontStyle::Normal) => 1,
    }
}

fn style_order(style: FontStyle) -> u8 {
    match style {
        FontStyle::Normal => 0,
        FontStyle::Italic => 1,
        FontStyle::Oblique => 2,
    }
}

fn source_priority(source: FontSource) -> u8 {
    match source {
        FontSource::ExplicitBytes => 0,
        FontSource::AppPrivate => 1,
        FontSource::System => 2,
    }
}

/// 一次字体选择请求：主字族、样式轴、显式 fallback 与可选语言。
///
/// 这是 render 层的私有/隐藏合同，用来让 resolver 和 engine 共享同一个
/// 不可变请求对象。语言只影响候选顺序与 OpenType language system，不进入
/// [`ResolvedFaceId`]。
#[doc(hidden)]
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FontSelectionRequest {
    family: FontFamily,
    weight: FontWeight,
    style: FontStyle,
    stretch: FontStretch,
    fallback: FontFallback,
    language: Option<FontLanguage>,
}

impl FontSelectionRequest {
    /// 用主字族与样式轴构造无显式 fallback、无语言的请求。
    pub fn new(family: impl Into<FontFamily>, weight: FontWeight, style: FontStyle) -> Self {
        Self {
            family: family.into(),
            weight,
            style,
            stretch: FontStretch::NORMAL,
            fallback: FontFallback::empty(),
            language: None,
        }
    }

    /// 设置 OpenType 宽度轴；未调用时使用 [`FontStretch::NORMAL`]。
    pub fn with_stretch(mut self, stretch: FontStretch) -> Self {
        self.stretch = stretch;
        self
    }

    /// 设置样式显式 fallback，优先级高于 policy 语言与全局 fallback。
    pub fn with_fallback(mut self, fallback: FontFallback) -> Self {
        self.fallback = fallback;
        self
    }

    /// 设置语言标签；`None` 保持 language-neutral 行为。
    pub fn with_language(mut self, language: Option<FontLanguage>) -> Self {
        self.language = language;
        self
    }

    /// 请求的主字族。
    pub fn family(&self) -> &FontFamily {
        &self.family
    }

    /// 请求的字重。
    pub fn weight(&self) -> FontWeight {
        self.weight
    }

    /// 请求的字形样式。
    pub fn style(&self) -> FontStyle {
        self.style
    }

    /// 请求的 OpenType 宽度轴。
    pub fn stretch(&self) -> FontStretch {
        self.stretch
    }

    /// 样式显式 fallback。
    pub fn fallback(&self) -> &FontFallback {
        &self.fallback
    }

    /// 请求语言。
    pub fn language(&self) -> Option<&FontLanguage> {
        self.language.as_ref()
    }

    /// 估算请求本身及其显式 fallback/语言名称保留的字节数。
    ///
    /// 族名与语言内部使用共享 `Arc<str>`，这里仍按完整内容累计以作保守
    /// 缓存预算；后续去重可能让真实新增分配低于该估算。
    #[doc(hidden)]
    pub fn retained_bytes(&self) -> usize {
        let mut bytes = std::mem::size_of::<Self>()
            .saturating_add(self.family.as_str().len())
            .saturating_add(std::mem::size_of_val(self.fallback.families()));
        for family in self.fallback.families() {
            bytes = bytes.saturating_add(family.as_str().len());
        }
        if let Some(language) = &self.language {
            bytes = bytes.saturating_add(language.as_str().len());
        }
        bytes
    }
}

/// 按 [`FontPolicy`] 的候选顺序解析字体请求。
///
/// 解析顺序固定为：请求主字族、样式显式 fallback、policy 中 exact language
/// fallback、逐级父语言 fallback、全局 policy fallback。每个候选字族内部
/// 使用 [`FontCatalog::resolve_with_stretch`] 的确定性排序；重复的
/// [`ResolvedFaceId`] 只保留首次出现的候选。语言不改变 catalog 排序或
/// face 身份，只改变候选顺序并作为 shaping 上下文传递给引擎。
#[doc(hidden)]
#[derive(Clone, Copy, Debug)]
pub struct FontResolver<'a> {
    catalog: &'a FontCatalog,
    policy: &'a FontPolicy,
}

impl<'a> FontResolver<'a> {
    /// 绑定不可变目录与上下文策略。
    pub fn new(catalog: &'a FontCatalog, policy: &'a FontPolicy) -> Self {
        Self { catalog, policy }
    }

    /// 解析字体请求。
    pub fn resolve(
        &self,
        family: &FontFamily,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
    ) -> Result<ResolvedFont, FontResolveError> {
        let request =
            FontSelectionRequest::new(family.clone(), weight, style).with_stretch(stretch);
        self.resolve_for_request(&request)
    }

    /// 解析字体请求并返回实际命中的目录条目元数据。
    pub fn resolve_with_metadata(
        &self,
        family: &FontFamily,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
    ) -> Result<(ResolvedFont, FontSource), FontResolveError> {
        let request =
            FontSelectionRequest::new(family.clone(), weight, style).with_stretch(stretch);
        self.resolve_with_metadata_for_request(&request)
    }

    /// 使用完整选择请求解析字体，并返回实际命中的目录条目元数据。
    pub fn resolve_with_metadata_for_request(
        &self,
        request: &FontSelectionRequest,
    ) -> Result<(ResolvedFont, FontSource), FontResolveError> {
        let entry = self.resolve_entry_for_request(request)?;
        Ok((
            ResolvedFont::from_face_slot(
                Arc::clone(&entry.slot),
                entry.family.clone(),
                entry.weight,
                entry.style,
            ),
            entry.source,
        ))
    }

    /// 使用完整选择请求解析字体。
    pub fn resolve_for_request(
        &self,
        request: &FontSelectionRequest,
    ) -> Result<ResolvedFont, FontResolveError> {
        self.resolve_with_metadata_for_request(request)
            .map(|(resolved, _)| resolved)
    }

    /// 解析带可选语言的字体请求。
    pub fn resolve_for_language(
        &self,
        family: &FontFamily,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        language: Option<&FontLanguage>,
    ) -> Result<ResolvedFont, FontResolveError> {
        let request = FontSelectionRequest::new(family.clone(), weight, style)
            .with_stretch(stretch)
            .with_language(language.cloned());
        self.resolve_for_request(&request)
    }

    /// 解析带可选语言的字体请求并返回实际命中元数据。
    pub fn resolve_with_metadata_for_language(
        &self,
        family: &FontFamily,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        language: Option<&FontLanguage>,
    ) -> Result<(ResolvedFont, FontSource), FontResolveError> {
        let request = FontSelectionRequest::new(family.clone(), weight, style)
            .with_stretch(stretch)
            .with_language(language.cloned());
        self.resolve_with_metadata_for_request(&request)
    }

    /// 按策略顺序返回所有不重复的候选 face。
    pub fn candidates(
        &self,
        family: &FontFamily,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
    ) -> Vec<Arc<FaceSlot>> {
        let request =
            FontSelectionRequest::new(family.clone(), weight, style).with_stretch(stretch);
        self.candidates_for_request(&request)
    }

    /// 按可选语言返回所有不重复的候选 face。
    pub fn candidates_for_language(
        &self,
        family: &FontFamily,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        language: Option<&FontLanguage>,
    ) -> Vec<Arc<FaceSlot>> {
        let request = FontSelectionRequest::new(family.clone(), weight, style)
            .with_stretch(stretch)
            .with_language(language.cloned());
        self.candidates_for_request(&request)
    }

    /// 按完整选择请求返回所有不重复的候选 face。
    pub fn candidates_for_request(&self, request: &FontSelectionRequest) -> Vec<Arc<FaceSlot>> {
        let mut seen: Vec<ResolvedFaceId> = Vec::new();
        let mut result = Vec::new();
        for candidate in self.candidate_families(request) {
            if let Some(entry) = self.catalog.resolve_entry(
                candidate,
                request.weight,
                request.style,
                request.stretch(),
            ) {
                if !seen.contains(entry.slot.id()) {
                    seen.push(entry.slot.id().clone());
                    result.push(Arc::clone(&entry.slot));
                }
            }
        }
        result
    }

    fn resolve_entry_for_request(
        &self,
        request: &FontSelectionRequest,
    ) -> Result<&'a CatalogEntry, FontResolveError> {
        for candidate in self.candidate_families(request) {
            if let Some(entry) = self.catalog.resolve_entry(
                candidate,
                request.weight,
                request.style,
                request.stretch(),
            ) {
                return Ok(entry);
            }
        }
        Err(FontResolveError::NotFound)
    }

    fn candidate_families<'b>(&'b self, request: &'b FontSelectionRequest) -> Vec<&'b FontFamily> {
        let mut families = Vec::new();
        let mut seen: Vec<&FontFamily> = Vec::new();
        let mut push = |family: &'b FontFamily| {
            if !seen.contains(&family) {
                seen.push(family);
                families.push(family);
            }
        };
        push(&request.family);
        for family in request.fallback.families() {
            push(family);
        }
        if let Some(language) = &request.language {
            for fallback in self.policy.language_fallback_chain(language) {
                for family in fallback.families() {
                    push(family);
                }
            }
        }
        for family in self.policy.fallback().families() {
            push(family);
        }
        families
    }
}

/// 字体原始单位度量（字体坐标系，y-up）。
///
/// `ascent` 与 `descent` 均以非负幅度保存原始字体单位；`line_gap` 同样非负。
/// 逻辑像素换算由 [`RawFontMetrics::to_logical_px`] 完成，方向翻转不进入
/// [`FontMetrics`]（后者统一为 y-down 逻辑像素的非负幅度）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RawFontMetrics {
    ascent: f32,
    descent: f32,
    line_gap: f32,
    units_per_em: u16,
}

impl RawFontMetrics {
    /// 构造原始度量；`descent` 可传字体惯例的负值，这里按幅度保存。
    pub fn new(
        ascent_units: f32,
        descent_units: f32,
        line_gap_units: f32,
        units_per_em: u16,
    ) -> Self {
        Self {
            ascent: finite_non_negative(ascent_units),
            descent: finite_non_negative(descent_units.abs()),
            line_gap: finite_non_negative(line_gap_units),
            units_per_em,
        }
    }

    /// 基线以上幅度（字体单位）。
    pub const fn ascent(self) -> f32 {
        self.ascent
    }

    /// 基线以下幅度（字体单位）。
    pub const fn descent(self) -> f32 {
        self.descent
    }

    /// 行间空隙（字体单位）。
    pub const fn line_gap(self) -> f32 {
        self.line_gap
    }

    /// 每 em 字体单位；`0` 表示未知。
    pub const fn units_per_em(self) -> u16 {
        self.units_per_em
    }

    /// 换算为指定字号的逻辑像素度量（y-down 非负幅度）。
    pub fn to_logical_px(self, size_px: f32) -> FontMetrics {
        let upem = f32::from(self.units_per_em.max(1));
        let size_px = if size_px.is_finite() {
            size_px.max(0.0)
        } else {
            0.0
        };
        let scale = size_px / upem;
        FontMetrics::new(
            self.ascent * scale,
            self.descent * scale,
            self.line_gap * scale,
            size_px,
            self.units_per_em,
        )
    }
}

/// 后端解析出的字体 face 数据。
///
/// T1 冻结数据形状：shaping 与 rasterization 必须消费同一份 `data` 与
/// `face_id.face_index`，不得仅凭 family name 重新查询系统字体。由
/// [`FontResolver`] 或 [`FontContext::resolve_font`] 构造的结果携带实际命中的
/// catalog 条目元数据，而不是请求中的 weight/style。
#[derive(Clone)]
pub struct ResolvedFont {
    face_id: ResolvedFaceId,
    family: FontFamily,
    weight: FontWeight,
    style: FontStyle,
    metrics: RawFontMetrics,
    data: Arc<[u8]>,
    slot: Option<Arc<FaceSlot>>,
}

impl ResolvedFont {
    /// 构造解析结果。
    pub fn new(
        face_id: ResolvedFaceId,
        family: FontFamily,
        weight: FontWeight,
        style: FontStyle,
        metrics: RawFontMetrics,
        data: Arc<[u8]>,
    ) -> Self {
        Self {
            face_id,
            family,
            weight,
            style,
            metrics,
            data,
            slot: None,
        }
    }

    /// 从已验证的 [`FaceSlot`] 构造解析结果，保证 bytes、face index 与 metrics
    /// 来自同一个 face。
    pub fn from_face_slot(
        slot: Arc<FaceSlot>,
        family: FontFamily,
        weight: FontWeight,
        style: FontStyle,
    ) -> Self {
        Self {
            face_id: slot.id().clone(),
            family,
            weight,
            style,
            metrics: slot.metrics(),
            data: Arc::clone(slot.data()),
            slot: Some(slot),
        }
    }

    /// 精确资源与 face 身份。
    pub fn face_id(&self) -> &ResolvedFaceId {
        &self.face_id
    }

    /// 实际命中的字族。
    pub fn family(&self) -> &FontFamily {
        &self.family
    }

    /// 实际命中的字重。
    pub fn weight(&self) -> FontWeight {
        self.weight
    }

    /// 实际命中的字形样式。
    pub fn style(&self) -> FontStyle {
        self.style
    }

    /// 原始字体单位度量。
    pub fn metrics(&self) -> RawFontMetrics {
        self.metrics
    }

    /// 可供 rustybuzz 与 rasterizer 共用的字体字节。
    pub fn data(&self) -> &Arc<[u8]> {
        &self.data
    }

    /// 若该解析结果来自已验证的 face slot，返回同一份共享 slot。
    pub fn face_slot(&self) -> Option<&Arc<FaceSlot>> {
        self.slot.as_ref()
    }
}

impl fmt::Debug for ResolvedFont {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedFont")
            .field("face_id", &self.face_id)
            .field("family", &self.family)
            .field("weight", &self.weight)
            .field("style", &self.style)
            .field("metrics", &self.metrics)
            .field("data_len", &self.data.len())
            .finish()
    }
}

/// 字体解析失败原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FontResolveError {
    /// 请求的字体族不存在。
    NotFound,
    /// 当前后端/阶段不支持该请求。
    Unsupported,
    /// 字体字节损坏或无法解析。
    InvalidData,
    /// 读取字体资源失败。
    Io(String),
}

impl fmt::Display for FontResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("font family not found"),
            Self::Unsupported => f.write_str("font request unsupported"),
            Self::InvalidData => f.write_str("font data is invalid"),
            Self::Io(message) => write!(f, "font resource I/O failed: {message}"),
        }
    }
}

impl std::error::Error for FontResolveError {}

/// 平台后端向 renderer 提供字体资源的集成契约。
///
/// Backend 实现本 trait，返回实际字体字节及其精确 resource/face 身份，
/// 供 rustybuzz 与 rasterizer 使用同一 face。T1 只冻结接口；完整 family
/// 解析与 fallback 在 T2 实现。
pub trait FontLocator {
    /// 解析指定字族/字重/样式的字体 face。
    fn resolve(
        &self,
        family: &FontFamily,
        weight: FontWeight,
        style: FontStyle,
    ) -> Result<ResolvedFont, FontResolveError>;
}

/// 汇总平台字体目录刷新必须加载的字族集合。
///
/// 顺序固定为：请求字族、全局 policy fallback、按语言标签排序的全部语言级
/// fallback；重复字族只保留首次出现。语言级 fallback 只有进入 catalog 后，
/// [`FontResolver`] 的语言候选链才能在真实平台发现层闭环。
#[doc(hidden)]
pub fn catalog_refresh_families(requested: &FontFamily, policy: &FontPolicy) -> Vec<FontFamily> {
    let mut families: Vec<FontFamily> = Vec::new();
    let mut push = |family: &FontFamily| {
        if !families.iter().any(|known| known == family) {
            families.push(family.clone());
        }
    };
    push(requested);
    for family in policy.fallback().families() {
        push(family);
    }
    for (_, fallback) in policy.language_fallbacks() {
        for family in fallback.families() {
            push(family);
        }
    }
    families
}

fn finite_non_negative(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use y901_ui::FontFallback;

    #[test]
    fn new_contexts_get_unique_identities_and_distinct_generations() {
        let first = FontContext::new().expect("context");
        let second = FontContext::new().expect("context");
        assert_ne!(first.identity(), second.identity());
        assert_eq!(first.revision(), FontContextRevision::INITIAL);
        assert_eq!(second.revision(), FontContextRevision::INITIAL);
        assert_ne!(
            first.generation(),
            second.generation(),
            "即使 revision 都是 1，不同 context 的 generation 也必须不同"
        );
        assert!(!first.generation().is_legacy());
    }

    #[test]
    fn revision_changes_only_for_context_level_events() {
        let context = FontContext::new().expect("context");
        let initial = context.generation();

        let fallback = FontFallback::new([FontFamily::new("Noto Sans SC")]);
        let policy = FontPolicy::with_fallback(fallback);
        let revision = context.set_policy(policy.clone()).expect("bump");
        assert_eq!(revision.get(), 2);
        assert_ne!(context.generation(), initial);

        let unchanged = context.set_policy(policy).expect("same policy");
        assert_eq!(unchanged.get(), 2, "相同策略不得递增 revision");

        let empty = context.set_policy(FontPolicy::new()).expect("bump");
        assert_eq!(empty.get(), 3);
    }

    #[test]
    fn revision_overflow_returns_error_and_keeps_old_revision() {
        let identity = FontContextIdentity::from_nonzero(9).expect("identity");
        let max = FontContextRevision::from_nonzero(u64::MAX).expect("revision");
        let context = FontContext::with_revision_for_test(identity, max, FontPolicy::new());

        assert_eq!(
            context.bump_revision(),
            Err(FontContextError::RevisionExhausted)
        );
        assert_eq!(context.revision(), max, "溢出后旧 revision 必须保持不变");

        let changed = FontPolicy::with_fallback(FontFallback::new([FontFamily::new("X")]));
        assert_eq!(
            context.set_policy(changed.clone()),
            Err(FontContextError::RevisionExhausted)
        );
        assert_eq!(
            context.policy(),
            FontPolicy::new(),
            "失败时旧策略也不得被提交"
        );
    }

    #[cfg(all(not(target_arch = "wasm32"), target_has_atomic = "64"))]
    #[test]
    fn identity_allocator_issues_u64_max_once_then_exhausts_without_wrapping() {
        let counter = AtomicU64::new(u64::MAX - 1);
        assert_eq!(id_alloc::allocate(&counter), Some(u64::MAX - 1));
        assert_eq!(id_alloc::allocate(&counter), Some(u64::MAX));
        assert_eq!(id_alloc::allocate(&counter), None);
        assert_eq!(id_alloc::allocate(&counter), None);
        assert_eq!(counter.load(std::sync::atomic::Ordering::Relaxed), 0);
    }

    #[cfg(all(not(target_arch = "wasm32"), target_has_atomic = "64"))]
    #[test]
    fn concurrent_context_allocation_is_unique() {
        use std::collections::HashSet;

        let threads: Vec<_> = (0..8)
            .map(|_| {
                std::thread::spawn(|| {
                    (0..512)
                        .map(|_| FontContextIdentity::allocate().expect("allocate"))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let mut seen = HashSet::new();
        for thread in threads {
            for identity in thread.join().expect("thread") {
                assert_ne!(identity.get(), 0);
                assert!(seen.insert(identity), "identity 必须全局唯一");
            }
        }
        assert_eq!(seen.len(), 8 * 512);
    }

    #[test]
    fn resource_ids_and_variations_are_part_of_face_identity() {
        let resource_a = FontResourceId::from_nonzero(1).expect("resource");
        let resource_b = FontResourceId::from_nonzero(2).expect("resource");
        let context = FontContextIdentity::from_nonzero(11).expect("context");
        let other_context = FontContextIdentity::from_nonzero(12).expect("context");
        let variation_a = VariationKey::new([(*b"wght", 400.0)]);
        let variation_b = VariationKey::new([(*b"wght", 700.0)]);
        assert_ne!(variation_a, variation_b);

        let face_a = ResolvedFaceId::new(context, resource_a, 0, variation_a.clone());
        let face_b = ResolvedFaceId::new(context, resource_a, 1, variation_a.clone());
        let face_c = ResolvedFaceId::new(context, resource_b, 0, variation_a.clone());
        let face_d = ResolvedFaceId::new(other_context, resource_a, 0, variation_a);
        assert_ne!(face_a, face_b, "TTC face_index 必须区分");
        assert_ne!(face_a, face_c, "resource identity 必须区分");
        assert_ne!(face_a, face_d, "context identity 必须区分");
        assert_eq!(face_a.context(), context);
        assert_eq!(face_a.face_index(), 0);
        assert_eq!(face_a.resource(), resource_a);

        let dedup = VariationKey::new([(*b"wght", 400.0), (*b"wght", 500.0), (*b"wdth", 100.0)]);
        assert_eq!(dedup.len(), 2);
        let collected: Vec<_> = dedup.iter().collect();
        assert_eq!(
            collected,
            vec![(*b"wdth", 100.0), (*b"wght", 500.0)],
            "最后一个同 tag 值生效且按 tag 排序"
        );
    }

    #[test]
    fn raw_metrics_convert_to_logical_pixels() {
        let raw = RawFontMetrics::new(1000.0, -250.0, 100.0, 1000);
        assert_eq!(raw.descent(), 250.0, "descent 以非负幅度保存");
        let logical = raw.to_logical_px(20.0);
        assert_eq!(logical.ascent(), 20.0);
        assert_eq!(logical.descent(), 5.0);
        assert_eq!(logical.line_gap(), 2.0);
        assert_eq!(logical.size_px(), 20.0);
        assert_eq!(logical.natural_line_height(), 27.0);
    }

    #[test]
    fn font_locator_contract_returns_shared_face_data() {
        struct FixtureLocator {
            family: FontFamily,
            data: Arc<[u8]>,
        }
        impl FontLocator for FixtureLocator {
            fn resolve(
                &self,
                family: &FontFamily,
                weight: FontWeight,
                style: FontStyle,
            ) -> Result<ResolvedFont, FontResolveError> {
                if family != &self.family {
                    return Err(FontResolveError::NotFound);
                }
                let resource = FontResourceId::from_nonzero(7).expect("resource");
                let context = FontContextIdentity::from_nonzero(9).expect("context");
                Ok(ResolvedFont::new(
                    ResolvedFaceId::new(context, resource, 0, VariationKey::empty()),
                    family.clone(),
                    weight,
                    style,
                    RawFontMetrics::new(800.0, -200.0, 0.0, 1000),
                    Arc::clone(&self.data),
                ))
            }
        }

        let locator = FixtureLocator {
            family: FontFamily::new("DejaVu Sans"),
            data: Arc::from(&b"ttf-bytes"[..]),
        };
        let resolved = locator
            .resolve(
                &FontFamily::new("DejaVu Sans"),
                FontWeight::BOLD,
                FontStyle::Italic,
            )
            .expect("resolve");
        assert_eq!(resolved.weight(), FontWeight::BOLD);
        assert_eq!(resolved.style(), FontStyle::Italic);
        assert_eq!(resolved.data().as_ref(), b"ttf-bytes");
        assert_eq!(resolved.face_id().face_index(), 0);
        assert!(matches!(
            locator.resolve(
                &FontFamily::new("Missing"),
                FontWeight::NORMAL,
                FontStyle::Normal
            ),
            Err(FontResolveError::NotFound)
        ));
    }

    fn fixture_context() -> FontContextIdentity {
        FontContextIdentity::from_nonzero(101).expect("context")
    }

    fn fixture_face(context: FontContextIdentity) -> Arc<FaceSlot> {
        fixture_face_bytes(context, crate::test_fonts::latin())
    }

    fn fixture_face_bytes(context: FontContextIdentity, data: Vec<u8>) -> Arc<FaceSlot> {
        Arc::new(
            FaceSlot::from_bytes(context, data, 0, VariationKey::empty()).expect("fixture face"),
        )
    }

    #[test]
    fn resource_ids_are_monotonic_and_shared_snapshots_keep_one_identity() {
        let first_id = FontResourceId::allocate().expect("resource id");
        let second_id = FontResourceId::allocate().expect("resource id");
        assert!(first_id < second_id, "resource ids 必须单调递增");
        assert_ne!(first_id.get(), 0);

        let first = FontResourceSnapshot::from_bytes(crate::test_fonts::latin()).expect("snapshot");
        let second =
            FontResourceSnapshot::from_bytes(crate::test_fonts::latin()).expect("snapshot");
        assert_ne!(
            first.id(),
            second.id(),
            "独立重新加载相同字节也必须产生新资源身份"
        );
        let shared = first.clone();
        assert_eq!(first.id(), shared.id(), "显式克隆必须共享资源身份");
        assert!(Arc::ptr_eq(first.data(), shared.data()));

        let bytes: Arc<[u8]> = Arc::from(crate::test_fonts::latin());
        let from_shared_a =
            FontResourceSnapshot::from_shared_bytes(Arc::clone(&bytes)).expect("snapshot");
        let from_shared_b = FontResourceSnapshot::from_shared_bytes(bytes).expect("snapshot");
        assert_ne!(
            from_shared_a.id(),
            from_shared_b.id(),
            "相同 Arc 指针不自动代表相同资源快照"
        );
    }

    #[cfg(all(not(target_arch = "wasm32"), target_has_atomic = "64"))]
    #[test]
    fn concurrent_resource_allocation_is_unique() {
        use std::collections::HashSet;

        let threads: Vec<_> = (0..4)
            .map(|_| {
                std::thread::spawn(|| {
                    (0..256)
                        .map(|_| FontResourceId::allocate().expect("resource id"))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let mut seen = HashSet::new();
        for thread in threads {
            for id in thread.join().expect("thread") {
                assert!(seen.insert(id), "资源 ID 必须并发唯一");
            }
        }
        assert_eq!(seen.len(), 4 * 256);
    }

    #[test]
    fn face_slot_validates_face_zero_and_rejects_foreign_or_invalid_faces() {
        let context = fixture_context();
        let slot = FaceSlot::from_bytes(
            context,
            crate::test_fonts::latin(),
            0,
            VariationKey::empty(),
        )
        .expect("TTF face 0");
        assert_eq!(slot.face_index(), 0);
        assert_eq!(slot.id().context(), context);
        assert!(slot.metrics().units_per_em() > 0);
        assert!(!slot.data().is_empty());

        assert!(matches!(
            FaceSlot::from_bytes(
                context,
                crate::test_fonts::latin(),
                1,
                VariationKey::empty()
            ),
            Err(FaceSlotError::InvalidFaceIndex {
                face_index: 1,
                face_count: None
            })
        ));
        assert!(matches!(
            FaceSlot::from_bytes(context, vec![0u8; 32], 0, VariationKey::empty()),
            Err(FaceSlotError::InvalidData(_))
        ));
        assert!(matches!(
            FaceSlot::from_bytes(
                context,
                crate::test_fonts::latin(),
                0,
                VariationKey::new([(*b"wght", 700.0)])
            ),
            Err(FaceSlotError::VariationUnsupported)
        ));
    }

    fn variable_slot(context: FontContextIdentity, weight: f32) -> FaceSlot {
        FaceSlot::from_bytes(
            context,
            crate::test_fonts::variable(),
            0,
            VariationKey::new([(*b"wght", weight)]),
        )
        .expect("variable fixture instance")
    }

    /// 独立于 `FaceSlot` 的 ground truth：直接解析字体字节并应用轴值。
    fn variable_ground_truth(weight: Option<f32>) -> RawFontMetrics {
        let data = crate::test_fonts::variable();
        let mut face = ttf_parser::Face::parse(&data, 0).expect("parse variable fixture");
        if let Some(weight) = weight {
            face.set_variation(ttf_parser::Tag::from_bytes(b"wght"), weight)
                .expect("wght axis");
        }
        let descent = face
            .typographic_descender()
            .map(i32::from)
            .unwrap_or_else(|| i32::from(face.descender()));
        RawFontMetrics::new(
            f32::from(face.ascender()),
            descent as f32,
            f32::from(face.line_gap()),
            face.units_per_em(),
        )
    }

    fn damaged_variable_font() -> Vec<u8> {
        let mut damaged = crate::test_fonts::variable();
        let original = ttf_parser::Face::parse(&damaged, 0).expect("parse variable fixture");
        let fvar_offset = usize::try_from(
            original
                .raw_face()
                .table_records
                .into_iter()
                .find(|record| record.tag == ttf_parser::Tag::from_bytes(b"fvar"))
                .expect("fixture fvar table")
                .offset,
        )
        .expect("fvar offset");
        damaged
            .get_mut(fvar_offset + 14..fvar_offset + 16)
            .expect("fvar instanceSize field")
            .copy_from_slice(&u16::MAX.to_be_bytes());
        damaged
    }

    #[test]
    fn variable_face_slot_binds_declared_axes_and_instance_metrics() {
        let context = fixture_context();
        let default = FaceSlot::from_bytes(
            context,
            crate::test_fonts::variable(),
            0,
            VariationKey::empty(),
        )
        .expect("default instance");
        let light = variable_slot(context, 400.0);
        let bold = variable_slot(context, 700.0);
        assert_eq!(light.id().variation().len(), 1);
        assert_eq!(
            light.id().variation().iter().collect::<Vec<_>>(),
            vec![(*b"wght", 400.0)],
            "绑定后的 identity 必须保留请求的轴值"
        );
        assert_ne!(
            light.id(),
            default.id(),
            "非空 variation 必须进入 ResolvedFaceId"
        );
        assert_ne!(light.id(), bold.id(), "不同轴值必须是不同 face identity");

        // 度量必须来自“已应用轴值”的 face，而不是默认实例。
        assert_eq!(default.metrics(), variable_ground_truth(None));
        assert_eq!(light.metrics(), variable_ground_truth(Some(400.0)));
        assert_eq!(bold.metrics(), variable_ground_truth(Some(700.0)));

        // 该字体的 MVAR 只变化 x-height / stroke；hhea 垂直度量保持稳定。
        // 实例化是否真正生效由 HVAR 推进宽度和 gvar 轮廓覆盖（下一个测试）。
        let data = bold.data();
        let gid = crate::font_engine::glyph_id_of_in_face(data, 0, 'H').expect("H glyph");
        let mut parsed = ttf_parser::Face::parse(data, 0).expect("parse");
        let default_advance = parsed
            .glyph_hor_advance(ttf_parser::GlyphId(gid))
            .expect("adv");
        parsed
            .set_variation(ttf_parser::Tag::from_bytes(b"wght"), 700.0)
            .expect("wght");
        let bold_advance = parsed
            .glyph_hor_advance(ttf_parser::GlyphId(gid))
            .expect("adv");
        assert_ne!(
            default_advance, bold_advance,
            "HVAR 必须让 wght 700 的推进宽度区别于默认实例"
        );
    }

    #[test]
    fn variable_face_slot_fails_closed_on_unknown_or_out_of_range_axes() {
        let context = fixture_context();
        assert!(matches!(
            FaceSlot::from_bytes(
                context,
                crate::test_fonts::variable(),
                0,
                VariationKey::new([(*b"zzzz", 1.0)])
            ),
            Err(FaceSlotError::UnknownVariationAxis([
                b'z', b'z', b'z', b'z'
            ]))
        ));
        match FaceSlot::from_bytes(
            context,
            crate::test_fonts::variable(),
            0,
            VariationKey::new([(*b"wght", 99.0)]),
        ) {
            Err(FaceSlotError::VariationOutOfRange {
                axis,
                value_bits,
                min_bits,
                max_bits,
            }) => {
                assert_eq!(axis, *b"wght");
                assert_eq!(
                    (value_bits, min_bits, max_bits),
                    (99.0f32.to_bits(), 100.0f32.to_bits(), 900.0f32.to_bits())
                );
            }
            other => panic!("wght 99 must fail closed, got {other:?}"),
        }
        match FaceSlot::from_bytes(
            context,
            crate::test_fonts::variable(),
            0,
            VariationKey::new([(*b"wdth", 100.5)]),
        ) {
            Err(FaceSlotError::VariationOutOfRange {
                axis,
                value_bits,
                min_bits,
                max_bits,
            }) => {
                assert_eq!(axis, *b"wdth");
                assert_eq!(
                    (value_bits, min_bits, max_bits),
                    (100.5f32.to_bits(), 62.5f32.to_bits(), 100.0f32.to_bits())
                );
            }
            other => panic!("wdth 100.5 must fail closed, got {other:?}"),
        }
        // 合法端点必须接受。
        let edge = FaceSlot::from_bytes(
            context,
            crate::test_fonts::variable(),
            0,
            VariationKey::new([(*b"wght", 900.0), (*b"wdth", 62.5)]),
        )
        .expect("axis endpoints are valid instances");
        assert_eq!(edge.id().variation().len(), 2);
    }

    #[test]
    fn named_instances_enumerate_fixture_in_stable_record_order() {
        let data = crate::test_fonts::variable();
        let face = ttf_parser::Face::parse(&data, 0).expect("parse variable fixture");
        let instances = named_instances(&face).expect("named instances");
        let expected = [
            ("Thin", 100.0),
            ("ExtraLight", 200.0),
            ("Light", 300.0),
            ("Regular", 400.0),
            ("Medium", 500.0),
            ("SemiBold", 600.0),
            ("Bold", 700.0),
            ("ExtraBold", 800.0),
            ("Black", 900.0),
        ];
        assert_eq!(instances.len(), expected.len());
        assert_eq!(
            instances,
            named_instances(&face).expect("stable second enumeration")
        );
        for (position, (expected_name, expected_weight)) in expected.iter().enumerate() {
            let instance = &instances[position];
            assert_eq!(
                instance.index(),
                u16::try_from(position).expect("fixture instance index")
            );
            assert_eq!(instance.name(), Some(*expected_name));
            assert_eq!(
                instance.variation().iter().collect::<Vec<_>>(),
                vec![(*b"wdth", 100.0), (*b"wght", *expected_weight),],
                "named instance coordinates must be exact and stable"
            );
        }
    }

    #[test]
    fn named_instance_lookup_rejects_out_of_range_indexes() {
        let data = crate::test_fonts::variable();
        let face = ttf_parser::Face::parse(&data, 0).expect("parse variable fixture");
        assert_eq!(
            named_instance_variation_key(&face, 9),
            Err(NamedInstanceError::OutOfRange {
                instance_index: 9,
                instance_count: 9,
            })
        );
        assert_eq!(
            named_instance_variation_key(&face, u16::MAX),
            Err(NamedInstanceError::OutOfRange {
                instance_index: u16::MAX,
                instance_count: 9,
            })
        );
        assert_eq!(
            named_instance_variation_key(&face, 8)
                .expect("last named instance")
                .len(),
            2
        );
    }

    #[test]
    fn named_instance_face_slot_has_distinct_identity_and_advance() {
        let context = fixture_context();
        let data = crate::test_fonts::variable();
        let parsed = ttf_parser::Face::parse(&data, 0).expect("parse variable fixture");
        let variation = named_instance_variation_key(&parsed, 6).expect("Bold named instance");
        assert_eq!(
            variation.iter().collect::<Vec<_>>(),
            vec![(*b"wdth", 100.0), (*b"wght", 700.0)]
        );

        let resource = Arc::new(FontResourceSnapshot::from_bytes(data).expect("font snapshot"));
        let default =
            FaceSlot::from_resource(context, Arc::clone(&resource), 0, VariationKey::empty())
                .expect("default face");
        let named =
            FaceSlot::from_resource(context, resource, 0, variation.clone()).expect("named face");
        assert_eq!(default.id().resource(), named.id().resource());
        assert_ne!(
            default.id(),
            named.id(),
            "named instance variation must change face identity"
        );
        assert_eq!(named.id().variation(), &variation);

        let slot_data = named.data();
        let glyph =
            crate::font_engine::glyph_id_of_in_face(slot_data, 0, 'H').expect("fixture H glyph");
        let default_bitmap =
            crate::font_engine::rasterize_gid_phased_in_face(slot_data, 0, glyph, 16.0, 0)
                .expect("default raster");
        let named_bitmap = crate::font_engine::rasterize_gid_phased_in_face_variation(
            slot_data,
            0,
            glyph,
            16.0,
            0,
            named.id().variation(),
        )
        .expect("named raster");
        assert_ne!(
            default_bitmap.advance, named_bitmap.advance,
            "named Bold advance must differ from the default instance"
        );
    }

    #[test]
    fn named_instance_slots_expand_in_order_without_state_leakage() {
        let context = fixture_context();
        let resource = Arc::new(
            FontResourceSnapshot::from_bytes(crate::test_fonts::variable())
                .expect("variable resource"),
        );
        let base =
            FaceSlot::from_resource(context, Arc::clone(&resource), 0, VariationKey::empty())
                .expect("default face");
        assert_eq!(base.variation_weight(), None);
        assert_eq!(base.default_variation_weight(), FontWeight::new(400));

        let slots = base.named_instance_slots().expect("named instance slots");
        assert_eq!(slots.len(), 9, "fixture must expose nine named instances");
        let expected_weights = [100u16, 200, 300, 400, 500, 600, 700, 800, 900];
        let mut identities = std::collections::HashSet::new();
        for (slot, expected_weight) in slots.iter().zip(expected_weights) {
            let expected_variation =
                VariationKey::new([(*b"wdth", 100.0), (*b"wght", f32::from(expected_weight))]);
            assert_eq!(slot.id().variation(), &expected_variation);
            assert_eq!(
                slot.variation_weight(),
                FontWeight::new(expected_weight),
                "wght axis must map to the exact integer weight"
            );
            assert_eq!(slot.id().resource(), base.id().resource());
            assert_eq!(slot.id().context(), base.id().context());
            assert_eq!(slot.face_index(), base.face_index());
            assert!(Arc::ptr_eq(slot.resource(), base.resource()));
            assert_ne!(slot.id(), base.id());
            assert!(
                identities.insert(slot.id().clone()),
                "each named instance must have a unique identity"
            );

            let standalone =
                FaceSlot::from_resource(context, Arc::clone(&resource), 0, expected_variation)
                    .expect("standalone named instance");
            assert_eq!(
                slot.metrics(),
                standalone.metrics(),
                "sequential expansion must not leak previous axis state"
            );
            assert_eq!(slot.stretch(), standalone.stretch());
            assert_eq!(slot.id(), standalone.id());
        }
    }

    #[test]
    fn named_instance_slots_are_empty_for_static_fonts_and_fail_closed_when_corrupt() {
        let static_face = fixture_face(fixture_context());
        assert_eq!(static_face.default_variation_weight(), None);
        let empty = static_face
            .named_instance_slots()
            .expect("static font has no named instances");
        assert!(empty.is_empty());

        let context = fixture_context();
        let damaged =
            FaceSlot::from_bytes(context, damaged_variable_font(), 0, VariationKey::empty())
                .expect("fvar axes remain parseable");
        assert!(matches!(
            damaged.named_instance_slots(),
            Err(FaceSlotError::InvalidData(_))
        ));
    }

    #[test]
    fn variation_weight_rounds_within_range_and_rejects_missing_or_invalid_wght() {
        assert_eq!(font_weight_for_variation(&VariationKey::empty()), None);
        assert_eq!(
            font_weight_for_variation(&VariationKey::new([(*b"wdth", 75.0)])),
            None
        );
        assert_eq!(
            font_weight_for_variation(&VariationKey::new([(*b"wght", 550.4)])),
            FontWeight::new(550)
        );
        assert_eq!(
            font_weight_for_variation(&VariationKey::new([(*b"wght", 550.6)])),
            FontWeight::new(551)
        );
        assert_eq!(
            font_weight_for_variation(&VariationKey::new([(*b"wght", 1.0)])),
            FontWeight::new(1)
        );
        assert_eq!(
            font_weight_for_variation(&VariationKey::new([(*b"wght", 1000.0)])),
            FontWeight::new(1000)
        );
        assert_eq!(
            font_weight_for_variation(&VariationKey::new([(*b"wght", 0.99)])),
            None,
            "out-of-range weights must fail closed, not clamp"
        );
        assert_eq!(
            font_weight_for_variation(&VariationKey::new([(*b"wght", 1000.01)])),
            None,
            "out-of-range weights must fail closed, not clamp"
        );
        assert_eq!(
            variable_slot(fixture_context(), 700.0).variation_weight(),
            FontWeight::new(700)
        );
    }

    #[test]
    fn variable_stretch_and_style_metadata_follow_declared_axes() {
        let context = fixture_context();
        let default = FaceSlot::from_bytes(
            context,
            crate::test_fonts::variable(),
            0,
            VariationKey::empty(),
        )
        .expect("default variable face");
        let condensed = FaceSlot::from_bytes(
            context,
            crate::test_fonts::variable(),
            0,
            VariationKey::new([(*b"wdth", 75.0)]),
        )
        .expect("condensed variable face");
        let extra_condensed = FaceSlot::from_bytes(
            context,
            crate::test_fonts::variable(),
            0,
            VariationKey::new([(*b"wdth", 62.5)]),
        )
        .expect("extra-condensed variable face");
        assert_eq!(default.stretch(), FontStretch::NORMAL);
        assert_eq!(condensed.stretch(), FontStretch::CONDENSED);
        assert_eq!(extra_condensed.stretch(), FontStretch::EXTRA_CONDENSED);
        assert_eq!(condensed.variation_style(), None);

        let stretch_cases = [
            (50.0, FontStretch::ULTRA_CONDENSED),
            (62.5, FontStretch::EXTRA_CONDENSED),
            (75.0, FontStretch::CONDENSED),
            (87.5, FontStretch::SEMI_CONDENSED),
            (100.0, FontStretch::NORMAL),
            (112.5, FontStretch::SEMI_EXPANDED),
            (125.0, FontStretch::EXPANDED),
            (150.0, FontStretch::EXTRA_EXPANDED),
            (200.0, FontStretch::ULTRA_EXPANDED),
        ];
        for (wdth, expected) in stretch_cases {
            assert_eq!(font_stretch_for_wdth(wdth), Some(expected));
        }
        assert_eq!(
            font_stretch_for_wdth(81.25),
            Some(FontStretch::CONDENSED),
            "midpoint ties must choose the lower width class deterministically"
        );
        assert_eq!(font_stretch_for_wdth(0.0), None);
        assert_eq!(font_stretch_for_wdth(-1.0), None);
        assert_eq!(font_stretch_for_wdth(f32::NAN), None);

        assert_eq!(font_style_for_variation(&VariationKey::empty()), None);
        assert_eq!(
            font_style_for_variation(&VariationKey::new([(*b"wght", 700.0)])),
            None
        );
        assert_eq!(
            font_style_for_variation(&VariationKey::new([(*b"ital", 0.0)])),
            Some(FontStyle::Normal)
        );
        assert_eq!(
            font_style_for_variation(&VariationKey::new([(*b"ital", 0.4)])),
            Some(FontStyle::Normal)
        );
        assert_eq!(
            font_style_for_variation(&VariationKey::new([(*b"ital", 1.0)])),
            Some(FontStyle::Italic)
        );
        assert_eq!(
            font_style_for_variation(&VariationKey::new([(*b"slnt", 0.0)])),
            Some(FontStyle::Normal)
        );
        assert_eq!(
            font_style_for_variation(&VariationKey::new([(*b"slnt", -12.0)])),
            Some(FontStyle::Oblique)
        );
        assert_eq!(
            font_style_for_variation(&VariationKey::new([(*b"slnt", 12.0)])),
            Some(FontStyle::Normal)
        );
        assert_eq!(
            font_style_for_variation(&VariationKey::new([(*b"ital", 0.0), (*b"slnt", -12.0),])),
            Some(FontStyle::Oblique)
        );
        assert_eq!(
            font_style_for_variation(&VariationKey::new([(*b"ital", 1.0), (*b"slnt", -12.0),])),
            Some(FontStyle::Italic)
        );
    }

    fn variable_font_with_style_axis(
        tag: [u8; 4],
        min: f32,
        default_value: f32,
        max: f32,
        named_instance_value: f32,
    ) -> Vec<u8> {
        fn fixed_16_16(raw: i32) -> [u8; 4] {
            raw.to_be_bytes()
        }
        let mut data = crate::test_fonts::variable();
        let fvar_offset = {
            let parsed = ttf_parser::Face::parse(&data, 0).expect("parse variable fixture");
            usize::try_from(
                parsed
                    .raw_face()
                    .table_records
                    .into_iter()
                    .find(|record| record.tag == ttf_parser::Tag::from_bytes(b"fvar"))
                    .expect("fixture fvar table")
                    .offset,
            )
            .expect("fvar offset")
        };
        let u16_at = |offset: usize| u16::from_be_bytes([data[offset], data[offset + 1]]);
        let axis_offset = usize::from(u16_at(fvar_offset + 4));
        let axis_count = usize::from(u16_at(fvar_offset + 8));
        let axis_size = usize::from(u16_at(fvar_offset + 10));
        let instance_count = usize::from(u16_at(fvar_offset + 12));
        let instance_size = usize::from(u16_at(fvar_offset + 14));
        assert_eq!(axis_count, 2, "fixture must expose wght + wdth");
        let axis_record = fvar_offset + axis_offset + axis_size;
        data[axis_record..axis_record + 4].copy_from_slice(&tag);
        data[axis_record + 4..axis_record + 8]
            .copy_from_slice(&fixed_16_16((min * 65536.0) as i32));
        data[axis_record + 8..axis_record + 12]
            .copy_from_slice(&fixed_16_16((default_value * 65536.0) as i32));
        data[axis_record + 12..axis_record + 16]
            .copy_from_slice(&fixed_16_16((max * 65536.0) as i32));
        let instances_start = fvar_offset + axis_offset + axis_count * axis_size;
        for index in 0..instance_count {
            let coordinate = instances_start + index * instance_size + 4 + 4;
            let value = if index == 0 {
                named_instance_value
            } else {
                default_value
            };
            data[coordinate..coordinate + 4]
                .copy_from_slice(&fixed_16_16((value * 65536.0) as i32));
        }
        data
    }

    #[test]
    fn default_variation_style_projects_fvar_defaults_not_named_instances() {
        let context = fixture_context();
        let plain = FaceSlot::from_bytes(
            context,
            crate::test_fonts::variable(),
            0,
            VariationKey::empty(),
        )
        .expect("default variable fixture");
        assert_eq!(
            plain.default_variation_style(),
            None,
            "wght/wdth-only fonts declare no style axis"
        );

        let slnt = variable_font_with_style_axis(*b"slnt", -12.0, 0.0, 0.0, -12.0);
        let slnt_default = FaceSlot::from_bytes(context, slnt.clone(), 0, VariationKey::empty())
            .expect("default slnt face");
        assert_eq!(
            slnt_default.default_variation_style(),
            Some(FontStyle::Normal),
            "the default face must follow the fvar default slant, not named instance 0"
        );
        assert_eq!(slnt_default.variation_style(), None);
        let oblique =
            FaceSlot::from_bytes(context, slnt, 0, VariationKey::new([(*b"slnt", -12.0)]))
                .expect("oblique slnt face");
        assert_eq!(oblique.variation_style(), Some(FontStyle::Oblique));
        assert_eq!(
            oblique.default_variation_style(),
            Some(FontStyle::Normal),
            "default projection is independent of the instance key"
        );

        let slnt_oblique_default =
            variable_font_with_style_axis(*b"slnt", -12.0, -12.0, 0.0, -12.0);
        let slnt_oblique_default =
            FaceSlot::from_bytes(context, slnt_oblique_default, 0, VariationKey::empty())
                .expect("oblique default face");
        assert_eq!(
            slnt_oblique_default.default_variation_style(),
            Some(FontStyle::Oblique)
        );

        let ital = variable_font_with_style_axis(*b"ital", 0.0, 0.0, 1.0, 1.0);
        let ital_default = FaceSlot::from_bytes(context, ital.clone(), 0, VariationKey::empty())
            .expect("default ital face");
        assert_eq!(
            ital_default.default_variation_style(),
            Some(FontStyle::Normal)
        );
        let italic = FaceSlot::from_bytes(context, ital, 0, VariationKey::new([(*b"ital", 1.0)]))
            .expect("italic face");
        assert_eq!(italic.variation_style(), Some(FontStyle::Italic));

        let ital_italic_default = variable_font_with_style_axis(*b"ital", 0.0, 1.0, 1.0, 1.0);
        let ital_italic_default =
            FaceSlot::from_bytes(context, ital_italic_default, 0, VariationKey::empty())
                .expect("italic default face");
        assert_eq!(
            ital_italic_default.default_variation_style(),
            Some(FontStyle::Italic)
        );
    }

    #[test]
    fn catalog_resolves_wdth_variation_by_mapped_stretch() {
        let context = fixture_context();
        let resource = Arc::new(
            FontResourceSnapshot::from_bytes(crate::test_fonts::variable())
                .expect("variable resource"),
        );
        let normal = Arc::new(
            FaceSlot::from_resource(
                context,
                Arc::clone(&resource),
                0,
                VariationKey::new([(*b"wdth", 100.0)]),
            )
            .expect("normal width face"),
        );
        let condensed = Arc::new(
            FaceSlot::from_resource(context, resource, 0, VariationKey::new([(*b"wdth", 75.0)]))
                .expect("condensed width face"),
        );
        assert_eq!(normal.stretch(), FontStretch::NORMAL);
        assert_eq!(condensed.stretch(), FontStretch::CONDENSED);

        let family = FontFamily::new("Variable Width");
        let mut builder = FontCatalog::builder(context);
        for slot in [&normal, &condensed] {
            builder
                .add_face(
                    family.clone(),
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                    Arc::clone(slot),
                )
                .expect("add width face");
        }
        let catalog = builder.build();
        assert_eq!(
            catalog
                .resolve_with_stretch(
                    &family,
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                    FontStretch::NORMAL,
                )
                .expect("normal width resolution")
                .id(),
            normal.id()
        );
        assert_eq!(
            catalog
                .resolve_with_stretch(
                    &family,
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                    FontStretch::CONDENSED,
                )
                .expect("condensed width resolution")
                .id(),
            condensed.id()
        );
    }

    #[test]
    fn request_stretch_defaults_to_normal_and_drives_resolver_selection() {
        let context = fixture_context();
        let resource = Arc::new(
            FontResourceSnapshot::from_bytes(crate::test_fonts::variable())
                .expect("variable resource"),
        );
        let normal = Arc::new(
            FaceSlot::from_resource(
                context,
                Arc::clone(&resource),
                0,
                VariationKey::new([(*b"wdth", 100.0)]),
            )
            .expect("normal width face"),
        );
        let condensed = Arc::new(
            FaceSlot::from_resource(
                context,
                Arc::clone(&resource),
                0,
                VariationKey::new([(*b"wdth", 75.0)]),
            )
            .expect("condensed width face"),
        );
        let family = FontFamily::new("Variable Width");
        let mut builder = FontCatalog::builder(context);
        for slot in [&normal, &condensed] {
            builder
                .add_face(
                    family.clone(),
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                    Arc::clone(slot),
                )
                .expect("add width face");
        }
        let catalog = builder.build();
        let policy = FontPolicy::new();
        let resolver = FontResolver::new(&catalog, &policy);

        let normal_request =
            FontSelectionRequest::new(family.clone(), FontWeight::NORMAL, FontStyle::Normal);
        assert_eq!(normal_request.stretch(), FontStretch::NORMAL);
        let condensed_request = normal_request.clone().with_stretch(FontStretch::CONDENSED);
        assert_eq!(condensed_request.stretch(), FontStretch::CONDENSED);
        assert_ne!(normal_request, condensed_request);

        assert_eq!(
            resolver
                .candidates_for_request(&normal_request)
                .first()
                .expect("normal candidate")
                .id(),
            normal.id()
        );
        assert_eq!(
            resolver
                .candidates_for_request(&condensed_request)
                .first()
                .expect("condensed candidate")
                .id(),
            condensed.id()
        );
        assert_eq!(
            resolver
                .resolve_for_request(&condensed_request)
                .expect("condensed resolution")
                .face_id(),
            condensed.id()
        );
        assert_eq!(
            resolver
                .resolve(
                    &family,
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                    FontStretch::CONDENSED,
                )
                .expect("explicit stretch resolution")
                .face_id(),
            condensed.id()
        );
    }

    #[test]
    fn named_instance_parsing_fails_closed_for_non_variable_and_corrupt_fvar() {
        let latin = crate::test_fonts::latin();
        let latin_face = ttf_parser::Face::parse(&latin, 0).expect("parse non-variable fixture");
        assert_eq!(
            named_instances(&latin_face),
            Err(NamedInstanceError::NotVariable)
        );
        assert_eq!(
            named_instance_variation_key(&latin_face, 0),
            Err(NamedInstanceError::NotVariable)
        );

        let damaged = damaged_variable_font();
        let damaged_face =
            ttf_parser::Face::parse(&damaged, 0).expect("fvar axes remain parseable");
        assert!(matches!(
            named_instances(&damaged_face),
            Err(NamedInstanceError::InvalidData(_))
        ));
        assert!(matches!(
            named_instance_variation_key(&damaged_face, 0),
            Err(NamedInstanceError::InvalidData(_))
        ));
    }

    #[test]
    fn variable_face_rasterization_uses_the_slot_instance() {
        let context = fixture_context();
        let light = variable_slot(context, 400.0);
        let bold = variable_slot(context, 700.0);
        let data = light.data();
        let gid = crate::font_engine::glyph_id_of_in_face(data, 0, 'H').expect("H glyph");

        let default_bitmap =
            crate::font_engine::rasterize_gid_phased_in_face(data, 0, gid, 16.0, 0)
                .expect("default raster");
        let light_bitmap = crate::font_engine::rasterize_gid_phased_in_face_variation(
            data,
            0,
            gid,
            16.0,
            0,
            light.id().variation(),
        )
        .expect("wght 400 raster");
        let bold_bitmap = crate::font_engine::rasterize_gid_phased_in_face_variation(
            data,
            0,
            gid,
            16.0,
            0,
            bold.id().variation(),
        )
        .expect("wght 700 raster");

        assert_eq!(
            default_bitmap.advance, light_bitmap.advance,
            "公开入口必须保持默认实例行为"
        );
        assert_eq!(
            default_bitmap.coverage, light_bitmap.coverage,
            "wght 400 是默认实例，像素必须与默认入口一致"
        );
        assert_ne!(
            light_bitmap.advance, bold_bitmap.advance,
            "推进宽度必须来自请求的实例"
        );
        assert_ne!(
            light_bitmap.coverage, bold_bitmap.coverage,
            "gvar 轮廓变化必须反映在覆盖度位图上"
        );
        assert!(
            (light_bitmap.ink_area() - bold_bitmap.ink_area()).abs() > 1.0,
            "wght 700 的墨量必须明显区别于 wght 400"
        );
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn variable_instance_propagates_through_shaping_face() {
        let context = fixture_context();
        let light = variable_slot(context, 400.0);
        let bold = variable_slot(context, 700.0);
        let shape = |slot: &FaceSlot| {
            let face = crate::text::ShapingFace::with_resolved_face(
                slot.data(),
                slot.face_index(),
                slot.id(),
            );
            crate::text::shape_run_with_shaping_face_context(
                &face,
                "H",
                16.0,
                0,
                crate::text::ShapeContext {
                    rtl: false,
                    script: crate::text::Script::Latin,
                },
            )
            .expect("shape H")
        };
        let run_light = shape(&light);
        let run_bold = shape(&bold);
        assert_eq!(run_light.glyphs.len(), 1);
        assert_eq!(run_bold.glyphs.len(), 1);
        assert_eq!(
            run_light.glyphs[0].key.glyph, run_bold.glyphs[0].key.glyph,
            "同一字符在同一字体内必须选到同一 glyph id"
        );
        assert_ne!(
            run_light.glyphs[0].advance, run_bold.glyphs[0].advance,
            "shaping 必须应用 slot 的 variation 实例"
        );
        assert!(
            run_bold.width > run_light.width,
            "wght 700 的整形宽度必须大于 wght 400"
        );
    }

    #[test]
    fn ttc_faces_share_resource_and_expose_distinct_identity_and_metrics() {
        let context = fixture_context();
        let resource = Arc::new(
            FontResourceSnapshot::from_bytes(crate::test_fonts::collection())
                .expect("TTC resource"),
        );
        assert_eq!(
            ttf_parser::fonts_in_collection(resource.data()),
            Some(2),
            "fixture must be a real two-face TTC"
        );

        let face_zero =
            FaceSlot::from_resource(context, Arc::clone(&resource), 0, VariationKey::empty())
                .expect("TTC face 0");
        let face_one =
            FaceSlot::from_resource(context, Arc::clone(&resource), 1, VariationKey::empty())
                .expect("TTC face 1");

        assert_eq!(face_zero.face_index(), 0);
        assert_eq!(face_one.face_index(), 1);
        assert_eq!(face_zero.id().resource(), resource.id());
        assert_eq!(face_one.id().resource(), resource.id());
        assert_ne!(
            face_zero.id(),
            face_one.id(),
            "same resource with a different collection face index is a different face identity"
        );
        assert!(Arc::ptr_eq(face_zero.resource(), face_one.resource()));
        assert!(Arc::ptr_eq(face_zero.resource(), &resource));
        assert_eq!(face_zero.data().as_ref(), resource.data().as_ref());
        assert_eq!(face_one.data().as_ref(), resource.data().as_ref());

        // Metrics and cmap coverage must come from the exact face index.
        for (slot, index) in [(&face_zero, 0u32), (&face_one, 1u32)] {
            let parsed =
                ttf_parser::Face::parse(slot.data(), index).expect("direct collection face");
            assert_eq!(slot.metrics().ascent(), f32::from(parsed.ascender()));
            assert_eq!(
                slot.metrics().descent(),
                parsed
                    .typographic_descender()
                    .map(i32::from)
                    .unwrap_or_else(|| i32::from(parsed.descender()))
                    .abs() as f32
            );
            assert_eq!(slot.metrics().line_gap(), f32::from(parsed.line_gap()));
            assert_eq!(slot.metrics().units_per_em(), parsed.units_per_em());
        }
        let sans_a = ttf_parser::Face::parse(face_zero.data(), 0)
            .expect("sans")
            .glyph_hor_advance(
                ttf_parser::Face::parse(face_zero.data(), 0)
                    .expect("sans")
                    .glyph_index('A')
                    .expect("A"),
            );
        let mono_a = ttf_parser::Face::parse(face_one.data(), 1)
            .expect("mono")
            .glyph_hor_advance(
                ttf_parser::Face::parse(face_one.data(), 1)
                    .expect("mono")
                    .glyph_index('A')
                    .expect("A"),
            );
        assert_ne!(
            sans_a, mono_a,
            "face 0 and face 1 must have distinct metrics"
        );

        let mut builder = FontCatalog::builder(context);
        builder
            .add_face(
                FontFamily::new("DejaVu Sans"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                Arc::new(face_zero.clone()),
            )
            .expect("sans catalog entry");
        builder
            .add_face(
                FontFamily::new("DejaVu Sans Mono"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                Arc::new(face_one.clone()),
            )
            .expect("mono catalog entry");
        let catalog = builder.build();
        assert_eq!(catalog.face_table().len(), 2);
        assert_eq!(
            catalog
                .resolve(
                    &FontFamily::new("DejaVu Sans Mono"),
                    FontWeight::NORMAL,
                    FontStyle::Normal
                )
                .expect("mono face")
                .id(),
            face_one.id()
        );
    }

    #[test]
    fn ttc_invalid_face_index_and_corrupt_collection_fail_closed() {
        let context = fixture_context();
        let collection = crate::test_fonts::collection();
        assert!(matches!(
            FaceSlot::from_bytes(context, collection.clone(), 2, VariationKey::empty()),
            Err(FaceSlotError::InvalidFaceIndex {
                face_index: 2,
                face_count: Some(2)
            })
        ));
        assert!(matches!(
            FaceSlot::from_bytes(context, collection.clone(), u32::MAX, VariationKey::empty()),
            Err(FaceSlotError::InvalidFaceIndex {
                face_index: u32::MAX,
                face_count: Some(2)
            })
        ));

        let mut truncated = collection;
        truncated.truncate(48);
        assert!(matches!(
            FaceSlot::from_bytes(context, truncated, 0, VariationKey::empty()),
            Err(FaceSlotError::InvalidData(_))
        ));

        let corrupt_header = b"ttcf\x00\x02\x00\x00\x00\x00\x00\x0b\xff\xff\xff\xff".to_vec();
        assert!(matches!(
            FaceSlot::from_bytes(context, corrupt_header, 0, VariationKey::empty()),
            Err(FaceSlotError::InvalidData(_)) | Err(FaceSlotError::InvalidFaceIndex { .. })
        ));
    }

    #[test]
    fn face_slot_rebinding_preserves_resource_face_and_metrics() {
        let old_context = FontContextIdentity::from_nonzero(201).expect("context");
        let new_context = FontContextIdentity::from_nonzero(202).expect("context");
        let slot = FaceSlot::from_bytes(
            old_context,
            crate::test_fonts::latin(),
            0,
            VariationKey::empty(),
        )
        .expect("face");
        let rebound = slot.with_context(new_context);
        assert_eq!(rebound.id().context(), new_context);
        assert_eq!(rebound.id().resource(), slot.id().resource());
        assert_eq!(rebound.id().face_index(), slot.id().face_index());
        assert_eq!(rebound.id().variation(), slot.id().variation());
        assert_eq!(rebound.metrics(), slot.metrics());
        assert!(Arc::ptr_eq(rebound.resource(), slot.resource()));
    }

    #[test]
    fn catalog_face_table_is_stable_deduplicated_and_exact() {
        let context = fixture_context();
        let slot_a = fixture_face(context);
        let slot_b = fixture_face(context);
        let mut builder = FontCatalog::builder(context);
        builder
            .add_face(
                FontFamily::new("Beta"),
                FontWeight::BOLD,
                FontStyle::Normal,
                Arc::clone(&slot_b),
            )
            .expect("add beta");
        builder
            .add_face(
                FontFamily::new("Alpha"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                Arc::clone(&slot_a),
            )
            .expect("add alpha");
        builder
            .add_face(
                FontFamily::new("Alpha alias"),
                FontWeight::NORMAL,
                FontStyle::Italic,
                Arc::clone(&slot_a),
            )
            .expect("add duplicate face");
        let catalog = builder.build();

        assert_eq!(catalog.len(), 3);
        assert_eq!(
            catalog.face_table().len(),
            2,
            "同一 face 在两个条目中只存一份"
        );
        assert!(Arc::ptr_eq(
            catalog.face(slot_a.id()).expect("face a"),
            &slot_a
        ));
        assert!(Arc::ptr_eq(
            catalog.face_table().get(slot_b.id()).expect("face b"),
            &slot_b
        ));
        let resolved = catalog
            .resolve(
                &FontFamily::new("alpha"),
                FontWeight::NORMAL,
                FontStyle::Normal,
            )
            .expect("case-insensitive family match");
        assert!(Arc::ptr_eq(&resolved, &slot_a));
        assert_eq!(
            catalog.faces().next().map(|slot| slot.id()),
            Some(slot_a.id()),
            "目录按 family/style/weight 稳定排序"
        );
    }

    #[test]
    fn catalog_orders_same_metadata_variations_deterministically() {
        let context = fixture_context();
        let resource = Arc::new(
            FontResourceSnapshot::from_bytes(crate::test_fonts::variable())
                .expect("variable resource"),
        );
        let light = Arc::new(
            FaceSlot::from_resource(
                context,
                Arc::clone(&resource),
                0,
                VariationKey::new([(*b"wght", 400.0)]),
            )
            .expect("light face"),
        );
        let bold = Arc::new(
            FaceSlot::from_resource(context, resource, 0, VariationKey::new([(*b"wght", 700.0)]))
                .expect("bold face"),
        );

        let build = |first: &Arc<FaceSlot>, second: &Arc<FaceSlot>| {
            let mut builder = FontCatalog::builder(context);
            for slot in [first, second] {
                builder
                    .add_face(
                        FontFamily::new("Variable"),
                        FontWeight::NORMAL,
                        FontStyle::Normal,
                        Arc::clone(slot),
                    )
                    .expect("add variable face");
            }
            builder.build()
        };
        let forward = build(&light, &bold);
        let reverse = build(&bold, &light);

        let variations = |catalog: &FontCatalog| {
            catalog
                .faces()
                .map(|slot| slot.id().variation().clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            variations(&forward),
            variations(&reverse),
            "catalog order must not depend on registration order"
        );
        assert_eq!(
            variations(&forward),
            vec![
                VariationKey::new([(*b"wght", 400.0)]),
                VariationKey::new([(*b"wght", 700.0)]),
            ]
        );
        assert_eq!(
            forward
                .resolve(
                    &FontFamily::new("Variable"),
                    FontWeight::NORMAL,
                    FontStyle::Normal
                )
                .expect("resolved")
                .id()
                .variation(),
            &VariationKey::new([(*b"wght", 400.0)])
        );
        assert_eq!(
            reverse
                .resolve(
                    &FontFamily::new("Variable"),
                    FontWeight::NORMAL,
                    FontStyle::Normal
                )
                .expect("resolved")
                .id()
                .variation(),
            &VariationKey::new([(*b"wght", 400.0)])
        );
    }

    #[test]
    fn catalog_rejects_foreign_contexts_without_mutating_old_snapshot() {
        let context = fixture_context();
        let foreign_context = FontContextIdentity::from_nonzero(102).expect("context");
        let local_face = fixture_face(context);
        let foreign_face = fixture_face(foreign_context);

        let mut local_builder = FontCatalog::builder(context);
        local_builder
            .add_face(
                FontFamily::new("Local"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                local_face,
            )
            .expect("local face");
        let local_catalog = local_builder.build();
        let mut foreign_builder = FontCatalog::builder(foreign_context);
        foreign_builder
            .add_face(
                FontFamily::new("Foreign"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                foreign_face,
            )
            .expect("foreign face");
        let foreign_catalog = foreign_builder.build();

        let font_context =
            FontContext::with_identity(context, FontPolicy::default()).expect("context");
        font_context
            .replace_catalog(local_catalog)
            .expect("local catalog");
        let before = font_context.snapshot();
        assert_eq!(
            font_context.replace_catalog(foreign_catalog),
            Err(FontContextError::CatalogContextMismatch)
        );
        assert_eq!(font_context.snapshot().revision(), before.revision());
        assert_eq!(font_context.catalog().len(), 1);
    }

    #[test]
    fn catalog_replacement_is_transactional_and_idempotent() {
        let context = fixture_context();
        let slot = fixture_face(context);
        let font_context =
            FontContext::with_identity(context, FontPolicy::default()).expect("context");
        let initial_generation = font_context.generation();

        let mut first_builder = FontCatalog::builder(context);
        first_builder
            .add_face(
                FontFamily::new("Stable"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                Arc::clone(&slot),
            )
            .expect("first catalog");
        let first = first_builder.build();
        let revision = font_context.replace_catalog(first).expect("replace");
        assert_eq!(revision.get(), 2);
        assert_ne!(font_context.generation(), initial_generation);

        let mut same_builder = FontCatalog::builder(context);
        same_builder
            .add_face(
                FontFamily::new("Stable"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                slot,
            )
            .expect("same catalog");
        assert_eq!(
            font_context.replace_catalog(same_builder.build()),
            Ok(revision),
            "内容相同的 catalog 不得递增 revision"
        );

        let max_identity = FontContextIdentity::from_nonzero(999).expect("identity");
        let max_revision = FontContextRevision::from_nonzero(u64::MAX).expect("revision");
        let exhausted =
            FontContext::with_revision_for_test(max_identity, max_revision, FontPolicy::default());
        let different_face = fixture_face(max_identity);
        let mut different_builder = FontCatalog::builder(max_identity);
        different_builder
            .add_face(
                FontFamily::new("Different"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                different_face,
            )
            .expect("different catalog");
        assert_eq!(
            exhausted.replace_catalog(different_builder.build()),
            Err(FontContextError::RevisionExhausted)
        );
        assert_eq!(exhausted.revision(), max_revision);
        assert!(
            exhausted.catalog().is_empty(),
            "失败时旧 catalog 必须保持有效"
        );
    }

    #[test]
    fn catalog_builder_rejects_face_from_another_context() {
        let context = fixture_context();
        let foreign = fixture_face(FontContextIdentity::from_nonzero(103).expect("context"));
        let mut builder = FontCatalog::builder(context);
        assert_eq!(
            builder.add_face(
                FontFamily::new("Foreign"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                foreign,
            ),
            Err(FontCatalogError::ContextMismatch)
        );
        assert!(
            builder.build().is_empty(),
            "失败构建不得提交 half-built 条目"
        );
    }

    #[test]
    fn catalog_resolution_does_not_depend_on_insertion_or_enumeration_order() {
        let context = fixture_context();
        let latin = fixture_face_bytes(context, crate::test_fonts::latin());
        let mono = fixture_face_bytes(context, crate::test_fonts::latin_mono());
        let expected: Arc<[u8]> = if latin.data().as_ref() <= mono.data().as_ref() {
            Arc::clone(latin.data())
        } else {
            Arc::clone(mono.data())
        };

        let mut forward = FontCatalog::builder(context);
        forward
            .add_face(
                FontFamily::new("Tie"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                Arc::clone(&latin),
            )
            .expect("latin");
        forward
            .add_face(
                FontFamily::new("Tie"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                Arc::clone(&mono),
            )
            .expect("mono");
        let mut reverse = FontCatalog::builder(context);
        reverse
            .add_face(
                FontFamily::new("Tie"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                mono,
            )
            .expect("mono");
        reverse
            .add_face(
                FontFamily::new("Tie"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                latin,
            )
            .expect("latin");

        let forward_face = forward
            .build()
            .resolve(
                &FontFamily::new("Tie"),
                FontWeight::NORMAL,
                FontStyle::Normal,
            )
            .expect("forward selection");
        let reverse_face = reverse
            .build()
            .resolve(
                &FontFamily::new("Tie"),
                FontWeight::NORMAL,
                FontStyle::Normal,
            )
            .expect("reverse selection");
        assert_eq!(
            forward_face.data().as_ref(),
            expected.as_ref(),
            "字节字典序必须决定稳定的最终候选"
        );
        assert_eq!(
            reverse_face.data().as_ref(),
            expected.as_ref(),
            "插入顺序不能改变候选"
        );
    }

    #[test]
    fn cell_allocator_issues_u64_max_once_then_exhausts_without_wrapping() {
        // 这条测试直接覆盖 wasm 单线程分支使用的同一份算法（host 上可执行）。
        let counter = std::cell::Cell::new(u64::MAX - 1);
        assert_eq!(cell_id_alloc::allocate(&counter), Some(u64::MAX - 1));
        assert_eq!(cell_id_alloc::allocate(&counter), Some(u64::MAX));
        assert_eq!(cell_id_alloc::allocate(&counter), None);
        assert_eq!(cell_id_alloc::allocate(&counter), None);
        assert_eq!(counter.get(), 0, "耗尽哨兵必须是 0");
    }

    #[test]
    fn catalog_equality_ignores_insertion_order_and_keeps_revision() {
        let context = fixture_context();
        let latin = fixture_face_bytes(context, crate::test_fonts::latin());
        let mono = fixture_face_bytes(context, crate::test_fonts::latin_mono());
        let font_context =
            FontContext::with_identity(context, FontPolicy::default()).expect("context");

        let mut forward = FontCatalog::builder(context);
        forward
            .add_face(
                FontFamily::new("Alpha"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                Arc::clone(&latin),
            )
            .expect("alpha");
        forward
            .add_face(
                FontFamily::new("Beta"),
                FontWeight::BOLD,
                FontStyle::Italic,
                Arc::clone(&mono),
            )
            .expect("beta");
        let forward = forward.build();

        let mut reverse = FontCatalog::builder(context);
        reverse
            .add_face(
                FontFamily::new("Beta"),
                FontWeight::BOLD,
                FontStyle::Italic,
                mono,
            )
            .expect("beta");
        reverse
            .add_face(
                FontFamily::new("Alpha"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                latin,
            )
            .expect("alpha");
        let reverse = reverse.build();

        assert_eq!(forward, reverse, "catalog 相等性必须与插入顺序无关");
        let revision = font_context.replace_catalog(forward).expect("replace");
        assert_eq!(
            font_context.replace_catalog(reverse),
            Ok(revision),
            "相同有效内容不得产生不必要的 revision"
        );
    }

    #[test]
    fn old_snapshot_and_catalog_stay_valid_after_replacement() {
        let context = fixture_context();
        let slot = fixture_face(context);
        let font_context =
            FontContext::with_identity(context, FontPolicy::default()).expect("context");

        let mut first = FontCatalog::builder(context);
        first
            .add_face(
                FontFamily::new("First"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                Arc::clone(&slot),
            )
            .expect("first");
        let first_revision = font_context
            .replace_catalog(first.build())
            .expect("replace first");

        let old_snapshot = font_context.snapshot();
        let old_catalog = font_context.catalog();

        let mut second = FontCatalog::builder(context);
        second
            .add_face(
                FontFamily::new("Second"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                slot,
            )
            .expect("second");
        let second_revision = font_context
            .replace_catalog(second.build())
            .expect("replace second");
        assert_eq!(second_revision.get(), first_revision.get() + 1);

        assert_eq!(old_snapshot.revision(), first_revision);
        assert!(
            old_snapshot
                .catalog()
                .resolve(
                    &FontFamily::new("First"),
                    FontWeight::NORMAL,
                    FontStyle::Normal
                )
                .is_some(),
            "旧 snapshot 的 catalog 在 replacement 后仍必须有效"
        );
        assert!(
            old_catalog
                .resolve(
                    &FontFamily::new("First"),
                    FontWeight::NORMAL,
                    FontStyle::Normal
                )
                .is_some(),
            "旧 catalog Arc 必须继续指向旧内容"
        );
        assert!(
            font_context
                .catalog()
                .resolve(
                    &FontFamily::new("Second"),
                    FontWeight::NORMAL,
                    FontStyle::Normal
                )
                .is_some(),
            "新 catalog 必须已发布"
        );
        assert_eq!(
            font_context.generation().revision(),
            second_revision.get(),
            "FontGeneration 必须来自最新已提交 snapshot"
        );
    }

    #[test]
    fn concurrent_readers_never_observe_torn_catalog_and_revision() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let context = fixture_context();
        let context =
            Arc::new(FontContext::with_identity(context, FontPolicy::default()).expect("context"));
        let slot = fixture_face(context.identity());
        let stop = Arc::new(AtomicBool::new(false));

        let readers: Vec<_> = (0..4)
            .map(|_| {
                let context = Arc::clone(&context);
                let stop = Arc::clone(&stop);
                std::thread::spawn(move || {
                    let mut last_revision = 0u64;
                    while !stop.load(Ordering::Relaxed) {
                        let snapshot = context.snapshot();
                        let revision = snapshot.revision().get();
                        assert!(revision >= last_revision, "revision 不得回退");
                        last_revision = revision;
                        if revision == 1 {
                            assert!(snapshot.catalog().is_empty());
                        } else {
                            let family = FontFamily::new(format!("snapshot-{revision}"));
                            assert!(
                                snapshot
                                    .catalog()
                                    .resolve(&family, FontWeight::NORMAL, FontStyle::Normal)
                                    .is_some(),
                                "catalog 内容必须与同一 snapshot 的 revision 配对"
                            );
                            assert_eq!(snapshot.catalog().len(), 1);
                        }
                    }
                })
            })
            .collect();

        for step in 2..=64u64 {
            let mut builder = FontCatalog::builder(context.identity());
            builder
                .add_face(
                    FontFamily::new(format!("snapshot-{step}")),
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                    Arc::clone(&slot),
                )
                .expect("face");
            let revision = context.replace_catalog(builder.build()).expect("replace");
            assert_eq!(revision.get(), step, "单写者下 revision 必须逐步递增");
        }

        stop.store(true, Ordering::Relaxed);
        for reader in readers {
            reader.join().expect("reader thread");
        }
    }

    #[test]
    fn font_stretch_validates_open_type_width_classes_and_defaults_to_normal() {
        assert_eq!(FontStretch::default(), FontStretch::NORMAL);
        assert_eq!(FontStretch::NORMAL.get(), 5);
        assert_eq!(FontStretch::new(0), None);
        assert_eq!(FontStretch::new(1), Some(FontStretch::ULTRA_CONDENSED));
        assert_eq!(FontStretch::new(9), Some(FontStretch::ULTRA_EXPANDED));
        assert_eq!(FontStretch::new(10), None);
    }

    #[test]
    fn catalog_tracks_face_stretch_from_font_data() {
        let context = fixture_context();
        let slot = fixture_face(context);
        assert_eq!(
            slot.stretch(),
            font_stretch_from_width(
                ttf_parser::Face::parse(slot.data(), slot.face_index())
                    .expect("fixture face")
                    .width()
            )
        );

        let mut builder = FontCatalog::builder(context);
        builder
            .add_face(
                FontFamily::new("Stretch"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                slot,
            )
            .expect("face");
        let catalog = builder.build();
        assert_eq!(
            catalog
                .resolve_with_stretch(
                    &FontFamily::new("Stretch"),
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                    FontStretch::CONDENSED,
                )
                .expect("resolved")
                .stretch(),
            FontStretch::NORMAL
        );
    }

    #[test]
    fn catalog_equality_distinguishes_source_metadata_for_same_face() {
        let context = fixture_context();
        let slot = fixture_face(context);

        let mut system = FontCatalog::builder(context);
        system
            .add_face_with_metadata(
                FontFamily::new("Source"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontSource::System,
                Arc::clone(&slot),
            )
            .expect("system face");

        let mut explicit = FontCatalog::builder(context);
        explicit
            .add_face_with_metadata(
                FontFamily::new("Source"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontSource::ExplicitBytes,
                slot,
            )
            .expect("explicit face");

        assert_ne!(
            system.build(),
            explicit.build(),
            "来源是解析和缓存语义的一部分，必须进入 catalog 相等性"
        );
    }

    #[test]
    fn catalog_resolution_prefers_explicit_bytes_over_system_for_same_face_request() {
        let context = fixture_context();
        let system = fixture_face_bytes(context, crate::test_fonts::latin());
        let explicit = fixture_face_bytes(context, crate::test_fonts::latin());

        let mut builder = FontCatalog::builder(context);
        builder
            .add_face_with_metadata(
                FontFamily::new("Source"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontSource::System,
                Arc::clone(&system),
            )
            .expect("system face");
        builder
            .add_face_with_metadata(
                FontFamily::new("Source"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontSource::ExplicitBytes,
                Arc::clone(&explicit),
            )
            .expect("explicit face");
        let catalog = builder.build();

        assert_eq!(catalog.entries[0].source, FontSource::ExplicitBytes);
        assert_eq!(catalog.entries[1].source, FontSource::System);

        let policy = FontPolicy::new();
        let resolver = FontResolver::new(&catalog, &policy);
        let (resolved, source) = resolver
            .resolve_with_metadata(
                &FontFamily::new("Source"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontStretch::NORMAL,
            )
            .expect("resolves");
        assert_eq!(source, FontSource::ExplicitBytes);
        assert_eq!(resolved.face_id(), explicit.id());
        assert_ne!(resolved.face_id(), system.id());
    }

    #[test]
    fn font_resolver_prefers_primary_family_then_policy_fallback_order() {
        let context = fixture_context();
        let latin = fixture_face_bytes(context, crate::test_fonts::latin());
        let mono = fixture_face_bytes(context, crate::test_fonts::latin_mono());

        let mut builder = FontCatalog::builder(context);
        builder
            .add_face(
                FontFamily::new("Primary"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                Arc::clone(&latin),
            )
            .expect("primary");
        builder
            .add_face(
                FontFamily::new("FallbackOne"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                Arc::clone(&mono),
            )
            .expect("fallback one");
        builder
            .add_face(
                FontFamily::new("FallbackTwo"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                Arc::clone(&latin),
            )
            .expect("fallback two");
        let catalog = builder.build();

        let policy = FontPolicy::with_fallback(FontFallback::new([
            FontFamily::new("FallbackOne"),
            FontFamily::new("FallbackTwo"),
        ]));
        let resolver = FontResolver::new(&catalog, &policy);

        let primary = resolver
            .resolve(
                &FontFamily::new("Primary"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontStretch::NORMAL,
            )
            .expect("primary resolves");
        assert_eq!(primary.face_id(), latin.id());

        let fallback = resolver
            .resolve(
                &FontFamily::new("Missing"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontStretch::NORMAL,
            )
            .expect("fallback resolves");
        assert_eq!(fallback.face_id(), mono.id());

        let candidates = resolver.candidates(
            &FontFamily::new("Missing"),
            FontWeight::NORMAL,
            FontStyle::Normal,
            FontStretch::NORMAL,
        );
        assert_eq!(
            candidates
                .iter()
                .map(|slot| slot.id().clone())
                .collect::<Vec<_>>(),
            vec![mono.id().clone(), latin.id().clone()]
        );
    }

    #[test]
    fn font_resolver_reports_not_found_without_candidates() {
        let context = fixture_context();
        let catalog = FontCatalog::builder(context).build();
        let policy = FontPolicy::new();
        let resolver = FontResolver::new(&catalog, &policy);
        assert!(matches!(
            resolver.resolve(
                &FontFamily::new("Missing"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontStretch::NORMAL,
            ),
            Err(FontResolveError::NotFound)
        ));
        assert!(resolver
            .candidates(
                &FontFamily::new("Missing"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontStretch::NORMAL,
            )
            .is_empty());
    }

    #[test]
    fn font_resolver_deduplicates_candidates_by_resolved_face_id() {
        let context = fixture_context();
        let latin = fixture_face_bytes(context, crate::test_fonts::latin());

        let mut builder = FontCatalog::builder(context);
        builder
            .add_face(
                FontFamily::new("Primary"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                Arc::clone(&latin),
            )
            .expect("primary");
        builder
            .add_face(
                FontFamily::new("Alias"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                latin,
            )
            .expect("alias");
        let catalog = builder.build();
        let policy = FontPolicy::with_fallback(FontFallback::new([
            FontFamily::new("Primary"),
            FontFamily::new("Alias"),
        ]));
        let resolver = FontResolver::new(&catalog, &policy);
        assert_eq!(
            resolver
                .candidates(
                    &FontFamily::new("Primary"),
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                    FontStretch::NORMAL,
                )
                .len(),
            1
        );
    }

    #[test]
    fn remove_resource_updates_revision_only_when_resource_exists() {
        let context = fixture_context();
        let slot = fixture_face(context);
        let policy = FontPolicy::with_fallback(FontFallback::new([FontFamily::new("Fallback")]));
        let font_context = FontContext::with_identity(context, policy.clone()).expect("context");
        let mut builder = FontCatalog::builder(context);
        builder
            .add_face(
                FontFamily::new("Removable"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                Arc::clone(&slot),
            )
            .expect("face");
        let revision = font_context
            .replace_catalog(builder.build())
            .expect("replace");
        assert_eq!(revision.get(), 2);
        let old_snapshot = font_context.snapshot();

        let missing = FontResourceId::from_nonzero(u64::MAX - 1).expect("resource");
        assert_eq!(font_context.remove_resource(missing), Ok(revision));
        assert_eq!(font_context.policy(), policy, "删除资源不得改变 policy");
        assert_eq!(old_snapshot.revision(), revision);
        assert!(old_snapshot
            .catalog()
            .resolve(
                &FontFamily::new("Removable"),
                FontWeight::NORMAL,
                FontStyle::Normal
            )
            .is_some());

        let removed = font_context
            .remove_resource(slot.id().resource())
            .expect("remove");
        assert_eq!(removed.get(), 3);
        assert!(font_context.catalog().is_empty());
        assert_eq!(font_context.policy(), policy, "删除资源不得改变 policy");
        assert!(
            old_snapshot
                .catalog()
                .resolve(
                    &FontFamily::new("Removable"),
                    FontWeight::NORMAL,
                    FontStyle::Normal
                )
                .is_some(),
            "删除资源后旧 snapshot 必须保持有效"
        );
        assert_eq!(
            font_context.remove_resource(slot.id().resource()),
            Ok(removed),
            "重复删除不存在的资源不得递增 revision"
        );
    }

    #[test]
    fn resolve_font_uses_one_snapshot_of_catalog_and_policy() {
        let context = fixture_context();
        let slot = fixture_face(context);
        let font_context = FontContext::with_identity(
            context,
            FontPolicy::with_fallback(FontFallback::new([FontFamily::new("Fallback")])),
        )
        .expect("context");
        let mut builder = FontCatalog::builder(context);
        builder
            .add_face(
                FontFamily::new("Fallback"),
                FontWeight::BOLD,
                FontStyle::Italic,
                Arc::clone(&slot),
            )
            .expect("fallback face");
        font_context
            .replace_catalog(builder.build())
            .expect("replace");

        let resolved = font_context
            .resolve_font(
                &FontFamily::new("Missing"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontStretch::NORMAL,
            )
            .expect("fallback resolves");
        assert_eq!(resolved.face_id(), slot.id());
        assert_eq!(resolved.family(), &FontFamily::new("Fallback"));
        assert_eq!(resolved.weight(), FontWeight::BOLD);
        assert_eq!(resolved.style(), FontStyle::Italic);

        let snapshot = font_context.snapshot();
        let revision = snapshot.revision();
        assert_eq!(revision.get(), 2);
    }

    #[test]
    fn font_resolver_returns_actual_hit_metadata_instead_of_request_metadata() {
        let context = fixture_context();
        let slot = fixture_face(context);
        let mut builder = FontCatalog::builder(context);
        builder
            .add_face(
                FontFamily::new("Fallback"),
                FontWeight::BOLD,
                FontStyle::Italic,
                Arc::clone(&slot),
            )
            .expect("fallback face");
        let catalog = builder.build();
        let policy = FontPolicy::with_fallback(FontFallback::new([FontFamily::new("Fallback")]));
        let resolver = FontResolver::new(&catalog, &policy);

        let (resolved, source) = resolver
            .resolve_with_metadata(
                &FontFamily::new("Missing"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontStretch::NORMAL,
            )
            .expect("fallback resolves");
        assert_eq!(resolved.face_id(), slot.id());
        assert_eq!(resolved.family(), &FontFamily::new("Fallback"));
        assert_eq!(resolved.weight(), FontWeight::BOLD);
        assert_eq!(resolved.style(), FontStyle::Italic);
        assert_eq!(source, FontSource::ExplicitBytes);
    }

    #[test]
    fn font_resolver_applies_explicit_then_exact_parent_language_and_global_order() {
        let context = fixture_context();
        let primary = fixture_face_bytes(context, crate::test_fonts::latin());
        let style_fallback = fixture_face_bytes(context, crate::test_fonts::latin_mono());
        let exact = fixture_face_bytes(context, crate::test_fonts::cjk());
        let parent = fixture_face_bytes(context, crate::test_fonts::emoji());
        let global = fixture_face_bytes(context, crate::test_fonts::latin());

        let mut builder = FontCatalog::builder(context);
        for (family, slot) in [
            ("Primary", &primary),
            ("StyleFallback", &style_fallback),
            ("Exact", &exact),
            ("Parent", &parent),
            ("Global", &global),
        ] {
            builder
                .add_face(
                    FontFamily::new(family),
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                    Arc::clone(slot),
                )
                .expect("catalog face");
        }
        let catalog = builder.build();

        let language = FontLanguage::parse("zh-Hant-HK").expect("language");
        let policy = FontPolicy::with_fallback(FontFallback::new([FontFamily::new("Global")]))
            .with_language_fallback(
                FontLanguage::parse("zh-hant").expect("zh-hant"),
                FontFallback::new([FontFamily::new("Exact")]),
            )
            .with_language_fallback(
                FontLanguage::parse("zh").expect("zh"),
                FontFallback::new([FontFamily::new("Parent")]),
            );
        let resolver = FontResolver::new(&catalog, &policy);
        let request = FontSelectionRequest::new(
            FontFamily::new("Primary"),
            FontWeight::NORMAL,
            FontStyle::Normal,
        )
        .with_fallback(FontFallback::new([FontFamily::new("StyleFallback")]))
        .with_language(Some(language.clone()));

        let candidates = resolver.candidates_for_request(&request);
        assert_eq!(
            candidates
                .iter()
                .map(|slot| slot.id().clone())
                .collect::<Vec<_>>(),
            vec![
                primary.id().clone(),
                style_fallback.id().clone(),
                exact.id().clone(),
                parent.id().clone(),
                global.id().clone(),
            ]
        );

        let missing = FontSelectionRequest::new(
            FontFamily::new("Missing"),
            FontWeight::NORMAL,
            FontStyle::Normal,
        )
        .with_language(Some(language));
        let resolved = resolver
            .resolve_for_request(&missing)
            .expect("language fallback");
        assert_eq!(resolved.family(), &FontFamily::new("Exact"));
        assert_eq!(resolved.face_id(), exact.id());

        let parent_only = FontSelectionRequest::new(
            FontFamily::new("Missing"),
            FontWeight::NORMAL,
            FontStyle::Normal,
        )
        .with_language(Some(FontLanguage::parse("zh-HK").expect("zh-hk")));
        let resolved = resolver
            .resolve_for_request(&parent_only)
            .expect("parent fallback");
        assert_eq!(resolved.family(), &FontFamily::new("Parent"));
        assert_eq!(resolved.face_id(), parent.id());

        let neutral = resolver.candidates_for_request(&FontSelectionRequest::new(
            FontFamily::new("Missing"),
            FontWeight::NORMAL,
            FontStyle::Normal,
        ));
        assert_eq!(
            neutral
                .iter()
                .map(|slot| slot.id().clone())
                .collect::<Vec<_>>(),
            vec![global.id().clone()]
        );
    }

    #[test]
    fn language_fallback_policy_change_bumps_context_revision_once() {
        let context = FontContext::new().expect("context");
        let policy = FontPolicy::new().with_language_fallback(
            FontLanguage::parse("zh").expect("zh"),
            FontFallback::new([FontFamily::new("Noto Sans SC")]),
        );
        let revision = context.set_policy(policy.clone()).expect("policy bump");
        assert_eq!(revision.get(), 2);
        assert_eq!(
            context.set_policy(policy.clone()).expect("same policy"),
            revision
        );
        let changed = policy.with_language_fallback(
            FontLanguage::parse("ja").expect("ja"),
            FontFallback::new([FontFamily::new("Noto Sans JP")]),
        );
        let changed_revision = context.set_policy(changed).expect("changed policy");
        assert_eq!(changed_revision.get(), 3);
    }

    #[test]
    fn catalog_refresh_families_include_language_fallbacks_in_stable_order() {
        let policy = FontPolicy::with_fallback(FontFallback::new([
            FontFamily::new("Global"),
            FontFamily::new("Requested"),
        ]))
        .with_language_fallback(
            FontLanguage::parse("ja").expect("ja"),
            FontFallback::new([FontFamily::new("Noto Sans JP"), FontFamily::new("Shared")]),
        )
        .with_language_fallback(
            FontLanguage::parse("zh").expect("zh"),
            FontFallback::new([FontFamily::new("Shared"), FontFamily::new("Noto Sans SC")]),
        );
        assert_eq!(
            catalog_refresh_families(&FontFamily::new("Requested"), &policy),
            vec![
                FontFamily::new("Requested"),
                FontFamily::new("Global"),
                FontFamily::new("Noto Sans JP"),
                FontFamily::new("Shared"),
                FontFamily::new("Noto Sans SC"),
            ],
            "语言级 fallback 必须进入刷新集合，且全局请求字族与跨语言重复项只出现一次"
        );
    }
}
