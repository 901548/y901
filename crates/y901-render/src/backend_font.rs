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

use y901_ui::{FontFamily, FontGeneration, FontMetrics, FontPolicy, FontStyle, FontWeight};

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
/// T1 只冻结身份表示，不实现 variable font 解析。轴按 tag 排序、去重；
/// `f32` 以位模式保存以获得稳定的 `Eq` / `Hash` / `PartialEq`。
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
    /// 本阶段尚未实现 variation 实例；带有非空 variation 的 slot 会被拒绝。
    VariationUnsupported,
    /// face 不属于目标字体上下文。
    ContextMismatch,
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
                f.write_str("variable font instances are not supported in this stage")
            }
            Self::ContextMismatch => f.write_str("font face belongs to another context"),
            Self::Resource(error) => write!(f, "font resource identity failed: {error}"),
        }
    }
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

/// OpenType `usWidthClass` 字体宽度轴（`1..=9`）。
///
/// 当前 `y901-ui` 公共契约尚未暴露 `FontStretch`；本类型只在隐藏的
/// `backend_font` 集成层使用，默认值为 [`FontStretch::NORMAL`]。
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FontStretch(u16);

impl FontStretch {
    /// 最窄宽度（`1`）。
    pub const ULTRA_CONDENSED: Self = Self(1);
    /// 极窄宽度（`2`）。
    pub const EXTRA_CONDENSED: Self = Self(2);
    /// 窄宽度（`3`）。
    pub const CONDENSED: Self = Self(3);
    /// 半窄宽度（`4`）。
    pub const SEMI_CONDENSED: Self = Self(4);
    /// 正常宽度（`5`）。
    pub const NORMAL: Self = Self(5);
    /// 半宽宽度（`6`）。
    pub const SEMI_EXPANDED: Self = Self(6);
    /// 宽宽度（`7`）。
    pub const EXPANDED: Self = Self(7);
    /// 极宽宽度（`8`）。
    pub const EXTRA_EXPANDED: Self = Self(8);
    /// 最宽宽度（`9`）。
    pub const ULTRA_EXPANDED: Self = Self(9);

    /// 构造合法宽度类别；`1..=9` 之外返回 `None`。
    pub const fn new(class: u16) -> Option<Self> {
        if class >= 1 && class <= 9 {
            Some(Self(class))
        } else {
            None
        }
    }

    /// 原始 `usWidthClass` 数值。
    pub const fn get(self) -> u16 {
        self.0
    }
}

impl Default for FontStretch {
    fn default() -> Self {
        Self::NORMAL
    }
}

impl From<ttf_parser::Width> for FontStretch {
    fn from(value: ttf_parser::Width) -> Self {
        Self(value.to_number())
    }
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
        if !variation.is_empty() {
            return Err(FaceSlotError::VariationUnsupported);
        }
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
        let face = ttf_parser::Face::parse(data, face_index)
            .map_err(|error| FaceSlotError::InvalidData(error.to_string()))?;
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
        let stretch = FontStretch::from(face.width());
        Ok(Self {
            id: ResolvedFaceId::new(context, resource.id(), face_index, variation),
            resource,
            metrics,
            stretch,
        })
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

/// 按 [`FontPolicy`] 的候选顺序解析字体请求。
///
/// 解析顺序固定为：主字族，然后按 `FontPolicy::fallback()` 的声明顺序逐个
/// 尝试；每个候选字族内部使用 [`FontCatalog::resolve_with_stretch`] 的确定性
/// 排序。重复的 `ResolvedFaceId` 只保留首次出现的候选。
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
        self.resolve_with_metadata(family, weight, style, stretch)
            .map(|(resolved, _)| resolved)
    }

    /// 解析字体请求并返回实际命中的目录条目元数据。
    pub fn resolve_with_metadata(
        &self,
        family: &FontFamily,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
    ) -> Result<(ResolvedFont, FontSource), FontResolveError> {
        let entry = self.resolve_entry(family, weight, style, stretch)?;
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

    /// 按策略顺序返回所有不重复的候选 face。
    pub fn candidates(
        &self,
        family: &FontFamily,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
    ) -> Vec<Arc<FaceSlot>> {
        let mut seen: Vec<ResolvedFaceId> = Vec::new();
        let mut result = Vec::new();
        for candidate in std::iter::once(family).chain(self.policy.fallback().families()) {
            if let Some(entry) = self
                .catalog
                .resolve_entry(candidate, weight, style, stretch)
            {
                if !seen.contains(entry.slot.id()) {
                    seen.push(entry.slot.id().clone());
                    result.push(Arc::clone(&entry.slot));
                }
            }
        }
        result
    }

    fn resolve_entry(
        &self,
        family: &FontFamily,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
    ) -> Result<&'a CatalogEntry, FontResolveError> {
        for candidate in std::iter::once(family).chain(self.policy.fallback().families()) {
            if let Some(entry) = self
                .catalog
                .resolve_entry(candidate, weight, style, stretch)
            {
                return Ok(entry);
            }
        }
        Err(FontResolveError::NotFound)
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
            FontStretch::from(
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
}
