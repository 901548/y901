//! `MyFontEngine`：自研引擎的图集层（Milestone 2）。
//!
//! 职责：把 M1 的覆盖度位图写进图集，管 LRU、管脏区协议、管度量。
//!
//! **三个与 legacy 一致的硬约束**：
//! 1. `cell_span` 直接调 `y901_core::char_width`（与 DirectWrite 路径同一来源）
//!    ——这是"格契约"，不是按字体 advance 反推；
//! 2. 图集像素格式：RGBA，`rgb` = 覆盖度，`a` = 255（与 DirectWrite 路径一致，两个后端都直接读）；
//! 3. `take_dirty`：`reset` 表示"整张图集重建"，消耗式（取走后置 false）。

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use y901_ui::{FontFamily, FontLanguage, FontMetrics, FontStyle, FontWeight, Size};

use super::fallback::{self, FallbackCluster, FallbackContext, FallbackSegment, FullFaceChoice};
use super::GlyphBitmap;
use crate::atlas::SkylinePacker;
use crate::backend_font::{
    FaceSlot, FaceSlotError, FontContext, FontContextIdentity, FontContextSnapshot, FontResolver,
    FontResourceSnapshot, FontSelectionRequest, FontStretch, ResolvedFaceId, VariationKey,
};
use crate::font::{
    ClusterCoverage, ClusterResolution, ContextUnsafeReason, DirtyRect, FontEngine, GlyphCoverage,
    GlyphInfo, MipSlot, ShapingIdentity,
};
use crate::text::{GlyphKey, ShapingFace};
#[cfg(feature = "shaping")]
use unicode_script::Script;

/// 一次 "按缩放选级" 的结果：实际用的级、字形信息、对应的图集坐标。
///
/// `level == 0` 时 `slot` 就是 L0 的图集区域（与 `glyph.atlas_x/...` 一致）。
pub struct MipSelection<'a> {
    /// 实际用到的级：0 = L0，1 = 1/2，2 = 1/4。
    pub level: usize,
    /// 字形信息（含 L0 度量）。
    pub glyph: &'a GlyphInfo,
    /// 该级在图集里的区域。
    pub slot: MipSlot,
}

/// 图集边长。
///
/// 1024² 对 CJK + 4 相位**不够**：1200 字 × 4 相位 = 4800 槽，
/// 而 1024² 只能装 ~2,300 槽（Skyline ~70% 利用率）→ 每帧抽动。
/// 2048² 约 9,000 槽，够用（16 MiB）。
const ATLAS_SIZE: u32 = 2048;
/// 字形之间的间隙（与 legacy 一致）。
const PADDING: u32 = 1;
/// 热集保护：最近 N 个字形不参与驱逐。
const PIN_LAST: usize = 512;
/// 字宽缓存的直映射槽数（2 KB）。碰撞只会退回重新解析，不影响正确性。
const ADVANCE_CACHE_SLOTS: usize = 256;
/// `char → GlyphKey` 记忆表的条目上限；到达高水位后整体清空并重新解析。
const KEY_CACHE_CAPACITY: usize = 4096;
/// 图集字形元数据缓存条目上限；超限时先按既有 LRU 驱逐，无法驱逐则拒绝新字形。
const GLYPH_CACHE_MAX_ENTRIES: usize = 16_384;
/// 最近使用文本的 fallback 解析计划数量上限。
const FALLBACK_PLAN_CACHE_CAPACITY: usize = 8;
/// fallback 计划缓存的总保留字节预算。
const FALLBACK_PLAN_CACHE_MAX_BYTES: usize = 2 * 1024 * 1024;
/// 单条 fallback 计划允许缓存的保留字节上限；超限计划仍正常返回但不再缓存。
const FALLBACK_PLAN_ENTRY_MAX_BYTES: usize = 512 * 1024;
/// 多码点 cluster 的序列探测缓存上限。
const SEQUENCE_SUPPORT_CACHE_CAPACITY: usize = 1024;
/// 单条序列探测键允许保留的 cluster 文本字节上限；超限时不缓存探测结果。
const SEQUENCE_SUPPORT_KEY_MAX_BYTES: usize = 4 * 1024;
/// 单个 face 对脚本 OpenType layout 能力的缓存上限。
#[cfg(feature = "shaping")]
const SCRIPT_LAYOUT_CACHE_CAPACITY: usize = 256;
/// 逐调用字体选择请求的候选链缓存上限。键按完整请求值比较，哈希只用于排序/淘汰。
const STYLED_FACE_CHAIN_CACHE_CAPACITY: usize = 32;
/// 逐调用候选链缓存的总保留字节预算。
const STYLED_FACE_CHAIN_CACHE_MAX_BYTES: usize = 1024 * 1024;
/// 单条候选链请求允许缓存的保留字节上限；超限请求仍正常解析但不缓存。
const STYLED_FACE_CHAIN_ENTRY_MAX_BYTES: usize = 64 * 1024;

/// 像素字号的缓存量化：至少 1px，非有限值退回 1。
///
/// 键与光栅化必须共用本函数，否则同一键会对应不同位图。
#[inline]
fn quantize_px(px: f32) -> u32 {
    if px.is_finite() && px > 0.0 {
        px.round().max(1.0) as u32
    } else {
        1
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct GlyphCacheKey {
    face: ResolvedFaceId,
    glyph: u32,
    phase: u8,
    px: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct FontSelectionIdentity {
    family: FontFamily,
    weight: FontWeight,
    style: FontStyle,
    stretch: FontStretch,
    language: Option<FontLanguage>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct SequenceSupportKey {
    face: ResolvedFaceId,
    cluster: String,
    language: Option<FontLanguage>,
}

impl SequenceSupportKey {
    fn retained_bytes(&self) -> usize {
        let mut bytes = std::mem::size_of::<Self>()
            .saturating_add(self.cluster.capacity())
            .saturating_add(
                self.face
                    .variation()
                    .len()
                    .saturating_mul(std::mem::size_of::<(u32, u32)>()),
            );
        if let Some(language) = &self.language {
            bytes = bytes.saturating_add(language.as_str().len());
        }
        bytes
    }
}

#[derive(Clone, Debug)]
struct PlannedFallbackCluster {
    range: Range<usize>,
    resolution: ClusterResolution,
}

#[derive(Clone, Debug)]
struct FallbackPlanEntry {
    text: String,
    runs: Vec<(Range<usize>, bool)>,
    faces: Vec<ResolvedFaceId>,
    language: Option<FontLanguage>,
    plan: Arc<[PlannedFallbackCluster]>,
}

impl FallbackPlanEntry {
    fn retained_bytes_for(
        text: &str,
        runs: &[(Range<usize>, bool)],
        faces: &[ResolvedFaceId],
        language: Option<&FontLanguage>,
        plan: &Arc<[PlannedFallbackCluster]>,
    ) -> usize {
        let mut bytes = std::mem::size_of::<Self>()
            .saturating_add(text.len())
            .saturating_add(
                runs.len()
                    .saturating_mul(std::mem::size_of::<(Range<usize>, bool)>()),
            )
            .saturating_add(
                faces
                    .len()
                    .saturating_mul(std::mem::size_of::<ResolvedFaceId>()),
            )
            .saturating_add(
                plan.len()
                    .saturating_mul(std::mem::size_of::<PlannedFallbackCluster>()),
            );
        for face in faces {
            bytes = bytes.saturating_add(
                face.variation()
                    .len()
                    .saturating_mul(std::mem::size_of::<(u32, u32)>()),
            );
        }
        if let Some(language) = language {
            bytes = bytes.saturating_add(language.as_str().len());
        }
        for cluster in plan.iter() {
            bytes = bytes.saturating_add(
                cluster
                    .resolution
                    .retained_bytes()
                    .saturating_sub(std::mem::size_of::<ClusterResolution>()),
            );
        }
        bytes
    }

    fn retained_bytes(&self) -> usize {
        Self::retained_bytes_for(
            &self.text,
            &self.runs,
            &self.faces,
            self.language.as_ref(),
            &self.plan,
        )
    }
}

/// 一次选面查询使用的 face 链与语言上下文。
#[derive(Clone, Copy)]
struct FaceSelection<'a> {
    faces: &'a [Arc<FaceSlot>],
    language: Option<&'a FontLanguage>,
}

/// 有界逐调用候选链缓存项；相等性按完整 [`FontSelectionRequest`] 比较。
#[derive(Clone, Debug)]
struct StyledFaceChainEntry {
    request: FontSelectionRequest,
    faces: Arc<[Arc<FaceSlot>]>,
}

impl StyledFaceChainEntry {
    fn retained_bytes_for(request: &FontSelectionRequest, faces: &Arc<[Arc<FaceSlot>]>) -> usize {
        let mut bytes = std::mem::size_of::<Self>()
            .saturating_add(request.retained_bytes())
            .saturating_add(std::mem::size_of_val(faces.as_ref()));
        for face in faces.iter() {
            bytes = bytes.saturating_add(
                face.id()
                    .variation()
                    .len()
                    .saturating_mul(std::mem::size_of::<(u32, u32)>()),
            );
        }
        bytes
    }

    fn retained_bytes(&self) -> usize {
        Self::retained_bytes_for(&self.request, &self.faces)
    }
}

impl Default for FontSelectionIdentity {
    fn default() -> Self {
        Self {
            family: FontFamily::default(),
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            stretch: FontStretch::NORMAL,
            language: None,
        }
    }
}

/// 自研字形引擎（图集 + LRU）。
pub struct MyFontEngine {
    /// 有序字体链；下标 0 是主面，`1..` 与 `GlyphKey.face` 的 fallback slot 对应。
    ///
    /// 每项保存完整资源字节、collection face index 与同源度量；图集缓存使用
    /// `ResolvedFaceId` 而不只是回退槽序号。
    faces: Vec<Arc<FaceSlot>>,
    /// 当前引擎的字体请求身份（family/weight/style），进入 shaped cache key。
    selection: FontSelectionIdentity,
    /// 构造时冻结的不可变字体上下文快照；只有从 `FontContext` 构造的引擎具备
    /// 逐调用请求重排能力。
    context_snapshot: Option<FontContextSnapshot>,
    /// 按完整请求值缓存的候选 face 链。
    styled_face_chains: Mutex<Vec<StyledFaceChainEntry>>,
    /// 逻辑字号（像素）。
    size: f32,
    /// 格尺寸（与 legacy 一致）。
    cell: Size,
    /// 基线高度（从字体 `ascender` 算）。
    ascent: f32,
    /// **基线下方的下伸高度**（从字体 `descender` 算，正数）。
    ///
    /// 与 `ascent` 一起决定"一行墨迹到底多深"：`ascent + descent`。
    /// 它通常**大于** `cell.height`（1em 行框），所以下伸字/圆字母会越过行框 1~2px。
    descent: f32,
    /// 图集：RGBA。
    atlas: Vec<u8>,
    atlas_size: u32,
    packer: SkylinePacker,
    /// 字形缓存：`(GlyphKey, phase, px)` → 字形信息。
    ///
    /// **键用 [`GlyphKey`] 而不是 `char`**：shaping 之后同一字符在不同上下文会对应
    /// 不同字形（连字、阿拉伯连写形），用 `char` 作键会让它们共用同一张位图。
    /// cell 路径用 `GlyphKey::from_char` 生成键，行为与以前完全一致。
    ///
    /// **第三个维度是字号**（px，取整）：同一个字在不同字号下是**不同的位图**，
    /// 必须分开存（否则 18px 的字会拿到 16px 的字形）。
    /// 默认字号用 `px_key()`（= 引擎 `size` 取整），**与加该维度前的行为一致**。
    cache: HashMap<GlyphCacheKey, GlyphInfo>,
    /// `char → GlyphKey` 的完整记忆表（含回退字体选择）。
    ///
    /// `glyph_at_size` 每画一个字符都要先解析键；只缓存 `gid` 仍会在
    /// `face_for` 里重复走回退链。这里把最终键一次算好，后续绘制只查表。
    /// `push_fallback` 会清空它（面选择可能变化）。
    key_cache: HashMap<char, Option<GlyphKey>>,
    /// 主字体每 em 的字体单位（与 `Face::units_per_em()` 同源）。
    units_per_em: f32,
    /// `char → advance（字体单位）` 的**无锁直映射缓存**。
    ///
    /// `advance(&self)` 不能写普通字段；用 `RefCell` 会让引擎变成 `!Sync`，
    /// 属于早期 API 不该引入的自动 trait 变化。这里用 `AtomicU64` 打包
    /// `(char + 1, f32 bits)`：高 32 位为 0 表示空槽，低 32 位 `u32::MAX`
    /// 表示"该字符在主字体里没有 advance"。碰撞时覆盖，仍保持正确。
    advance_cache: [AtomicU64; ADVANCE_CACHE_SLOTS],
    /// 当前帧号（LRU 用）。
    frame: u64,
    /// 待上传的脏区。
    dirty: Vec<DirtyRect>,
    /// 图集是否需要整张重建。
    reset_pending: bool,
    /// 上一帧驱逐了多少个字形（验收用）。
    evicted_last_frame: usize,
    /// 有界 fallback 计划缓存；键使用完整文本与完整 face 身份，避免哈希碰撞。
    fallback_plans: Mutex<Vec<FallbackPlanEntry>>,
    /// 多码点 cluster 的 shaping 序列支持缓存。
    sequence_support_cache: Mutex<HashMap<SequenceSupportKey, bool>>,
    /// 复杂脚本的 OpenType layout 表/脚本标签能力缓存。
    #[cfg(feature = "shaping")]
    script_layout_cache: Mutex<HashMap<(ResolvedFaceId, Script), bool>>,
    /// **不可见格式字符**（当前只有 U+00AD SOFT HYPHEN）的零尺寸字形。
    ///
    /// 字体里可能给 soft hyphen 一个可见连字符轮廓；按 Unicode 语义它只在
    /// “恰好断行”时由排版层补画 `-`，其余位置必须完全不可见。这里返回空字形
    /// 而不是 `None`，避免上层把它误判成缺字。
    blank: GlyphInfo,
}

const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<MyFontEngine>();
};

/// **字体集（TTC）相关的提示文本**（单一来源，便于测试断言）。
///
/// 为何只在「解析已经失败」时用它：`ttf_parser` **能**直接读 TTC 的第 0 个 face，
/// 所以不能预先拒绝 `ttcf`（实测：hash-gate 使用的字体就能崩开）。
/// 但一旦它真失败，原始报错像“文件损坏”，而实际原因往往是多 face 容器。
pub const TTC_HINT: &str =
    "（检测到 ttcf 文件头：这是 TTC 字体集容器）请导出单个 TTF/OTF 字重后重试。";

/// **是否为字体集（TTC）**：看前 4 字节是否为 `ttcf`。
pub fn is_ttc(data: &[u8]) -> bool {
    data.len() >= 4 && &data[..4] == b"ttcf"
}

/// 字体字节能否作为可用的 TTF/OTF/TTC face 解析。
///
/// 供“主字体尚未到达时先缓存回退字体”这类场景做前置校验：只把会被
/// [`MyFontEngine::push_fallback`] 接受的字节放进缓存，避免坏字体在主字体
/// 到来后污染整条重建链。
pub fn is_supported_font_data(data: &[u8]) -> bool {
    !data.is_empty() && ttf_parser::Face::parse(data, 0).is_ok()
}

#[cfg(feature = "shaping")]
fn script_tag_matches_short_name(tag: ttf_parser::Tag, short_name: &str) -> bool {
    let bytes = tag.to_bytes();
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1] == b' ' {
        end -= 1;
    }
    if end == 0 {
        return false;
    }
    let wanted: Vec<u8> = short_name
        .bytes()
        .map(|byte| byte.to_ascii_lowercase())
        .collect();
    let tag: Vec<u8> = bytes[..end]
        .iter()
        .map(|byte| byte.to_ascii_lowercase())
        .collect();
    wanted.starts_with(&tag)
}

#[cfg(feature = "shaping")]
fn language_system_has_active_features(
    language: Option<ttf_parser::opentype_layout::LanguageSystem<'_>>,
    table: &ttf_parser::opentype_layout::LayoutTable<'_>,
) -> bool {
    let Some(language) = language else {
        return false;
    };
    let required = language
        .required_feature
        .and_then(|index| table.features.get(index))
        .is_some_and(|feature| !feature.lookup_indices.is_empty());
    required
        || language
            .feature_indices
            .into_iter()
            .filter_map(|index| table.features.get(index))
            .any(|feature| !feature.lookup_indices.is_empty())
}

#[cfg(feature = "shaping")]
fn script_record_has_active_features(
    script: ttf_parser::opentype_layout::Script<'_>,
    table: &ttf_parser::opentype_layout::LayoutTable<'_>,
) -> bool {
    if language_system_has_active_features(script.default_language, table) {
        return true;
    }
    (0..script.languages.len())
        .any(|index| language_system_has_active_features(script.languages.get(index), table))
}

#[cfg(feature = "shaping")]
fn face_layout_supports_script(slot: &FaceSlot, script: Script) -> bool {
    let Ok(face) = ttf_parser::Face::parse(slot.data().as_ref(), slot.face_index()) else {
        return false;
    };
    let short_name = script.short_name();
    let tables = face.tables();
    for table in [tables.gsub, tables.gpos].into_iter().flatten() {
        if table.features.is_empty() || table.lookups.is_empty() {
            continue;
        }
        for index in 0..table.scripts.len() {
            let Some(record) = table.scripts.get(index) else {
                continue;
            };
            if script_tag_matches_short_name(record.tag, short_name)
                && script_record_has_active_features(record, &table)
            {
                return true;
            }
        }
    }
    false
}

impl MyFontEngine {
    /// 这个字符是否必须由字体 cmap 提供一个独立字形。
    ///
    /// 组合记号、emoji 修饰符等可见字符必须覆盖；ZWJ、variation selector、tag、
    /// 控制符与其他默认 ignorable 字符不要求 cmap —— 它们由 shaper 解释。
    /// cluster 选面与缺字诊断共用这一口径，避免 format 字符被误报缺字。
    pub(crate) fn coverage_requires_glyph(ch: char) -> bool {
        if ch.is_control() || Self::is_variation_selector(ch) {
            return false;
        }
        !matches!(
            ch as u32,
            0x00AD // soft hyphen
            | 0x061C // Arabic letter mark
            | 0x200B..=0x200F // ZWSP..RLM (含 ZWNJ / ZWJ)
            | 0x202A..=0x202E // bidi controls
            | 0x2060..=0x206F // word joiner / invisible operators
            | 0xFEFF // BOM
            | 0x1BCA0..=0x1BCA3 // shorthand format controls
            | 0x1D173..=0x1D17A // musical format controls
            | 0xE0000..=0xE0FFF // tags + VS supplement
        )
    }

    fn is_variation_selector(ch: char) -> bool {
        matches!(
            ch as u32,
            0x180B..=0x180D // Mongolian free variation selectors
            | 0x180F // Mongolian free variation selector four
            | 0xFE00..=0xFE0F // VS1..VS16
            | 0xE0100..=0xE01EF // VS17..VS256
        )
    }

    /// 创建引擎。
    ///
    /// 输入：`data`（TTF/OTF 字节，必须常驻）、`size_px`、`cell`。
    /// 返回：`Err` = 字体解析失败。副作用：无。
    pub fn new(data: Vec<u8>, size_px: f32, cell: Size) -> Result<Self, String> {
        Self::new_with_face(data, 0, size_px, cell)
    }

    /// 用 collection 内指定 face 创建引擎。
    ///
    /// 与 [`Self::new`] 相同，但允许 TTC/OTC 选择非零 `face_index`；单字体
    /// 只接受 face 0，越界或集合头损坏会返回错误而不是回退到 face 0。
    #[doc(hidden)]
    pub fn new_with_face(
        data: Vec<u8>,
        face_index: u32,
        size_px: f32,
        cell: Size,
    ) -> Result<Self, String> {
        let context = FontContextIdentity::allocate()
            .map_err(|error| format!("字体上下文身份分配失败：{error}"))?;
        let ttc = is_ttc(&data);
        let slot = FaceSlot::from_bytes(context, data, face_index, VariationKey::empty()).map_err(
            |e| {
                if ttc {
                    format!("字体解析失败（{e}）{TTC_HINT}")
                } else {
                    format!("字体解析失败：{e}")
                }
            },
        )?;
        Self::from_face_slot(Arc::new(slot), size_px, cell)
    }

    /// 从已验证的共享 [`FaceSlot`] 创建引擎。
    ///
    /// 调用方负责让 slot 的上下文与目标 `FontContext` 一致；后续
    /// [`Self::push_face_slot`] 要求新 face 属于同一上下文。
    #[doc(hidden)]
    pub fn from_face_slot(slot: Arc<FaceSlot>, size_px: f32, cell: Size) -> Result<Self, String> {
        let metrics = slot.metrics();
        let units = f32::from(metrics.units_per_em().max(1));
        let ascent = metrics.ascent() * size_px / units;
        let descent = metrics.descent() * size_px / units;
        Ok(Self {
            faces: vec![slot],
            selection: FontSelectionIdentity::default(),
            context_snapshot: None,
            styled_face_chains: Mutex::new(Vec::new()),
            size: size_px,
            cell,
            ascent,
            descent,
            atlas: vec![0; (ATLAS_SIZE * ATLAS_SIZE * 4) as usize],
            atlas_size: ATLAS_SIZE,
            packer: SkylinePacker::new(ATLAS_SIZE),
            cache: HashMap::new(),
            key_cache: HashMap::new(),
            units_per_em: units,
            advance_cache: std::array::from_fn(|_| AtomicU64::new(0)),
            frame: 0,
            dirty: Vec::new(),
            reset_pending: true,
            evicted_last_frame: 0,
            fallback_plans: Mutex::new(Vec::new()),
            sequence_support_cache: Mutex::new(HashMap::new()),
            #[cfg(feature = "shaping")]
            script_layout_cache: Mutex::new(HashMap::new()),
            blank: GlyphInfo {
                width: 0,
                height: 0,
                bearing_x: 0,
                bearing_y: 0,
                advance: 0.0,
                atlas_x: 0,
                atlas_y: 0,
                last_used: 0,
                ink: 0.0,
                mips: [None, None, None],
            },
        })
    }

    /// 从共享 face 与不可变字体上下文快照构造引擎。
    ///
    /// 与 [`Self::from_face_slot`] 相同地固定初始 face 链，同时保留 catalog 与
    /// policy 快照，使 styled [`FontSelectionRequest`] 能按发布后的元数据重排
    /// 候选链。primary 必须属于快照 catalog 的上下文；否则 fail closed。
    #[doc(hidden)]
    pub fn from_face_slot_with_snapshot(
        slot: Arc<FaceSlot>,
        snapshot: FontContextSnapshot,
        size_px: f32,
        cell: Size,
    ) -> Result<Self, String> {
        if slot.id().context() != snapshot.catalog().context() {
            return Err(format!(
                "font face context {:?} does not match snapshot catalog context {:?}",
                slot.id().context(),
                snapshot.catalog().context()
            ));
        }
        let mut engine = Self::from_face_slot(slot, size_px, cell)?;
        engine.context_snapshot = Some(snapshot);
        Ok(engine)
    }

    /// 从 backend 已发布的 [`FontContext`] 快照构造字体引擎。
    ///
    /// 一次性读取同一份 revision / policy / [`crate::backend_font::FontCatalog`]
    /// 快照，按 [`FontResolver::candidates`] 的确定性顺序取主面与策略候选面，
    /// 再把它们作为同一引擎的有序字体链。请求字族不在目录时会按策略回退到
    /// 第一个可解析候选；完全没有候选时返回错误，不静默使用任意系统字体。
    #[doc(hidden)]
    pub fn from_font_context(
        context: &FontContext,
        family: &FontFamily,
        weight: FontWeight,
        style: FontStyle,
        size_px: f32,
        cell: Size,
    ) -> Result<Self, String> {
        let request = FontSelectionRequest::new(family.clone(), weight, style);
        Self::from_font_context_with_request(context, &request, size_px, cell)
    }

    /// 用完整字体选择请求构造引擎。
    ///
    /// 请求中的字体族、样式、显式 fallback 和可选语言共同决定有序 face
    /// 链。语言只改变候选顺序与 shaping 上下文，不进入 `ResolvedFaceId`；
    /// 相同 face 集合下不同语言仍会产生不同的 shaped cache request 身份。
    #[doc(hidden)]
    pub fn from_font_context_with_request(
        context: &FontContext,
        request: &FontSelectionRequest,
        size_px: f32,
        cell: Size,
    ) -> Result<Self, String> {
        let snapshot = context.snapshot();
        let resolver = FontResolver::new(snapshot.catalog().as_ref(), snapshot.policy());
        let candidates = resolver.candidates_for_request(request);
        let Some((primary, fallbacks)) = candidates.split_first() else {
            return Err(format!(
                "font catalog has no candidate for family '{}'",
                request.family().as_str()
            ));
        };
        let mut engine = Self::from_face_slot(Arc::clone(primary), size_px, cell)?;
        engine.selection = FontSelectionIdentity {
            family: request.family().clone(),
            weight: request.weight(),
            style: request.style(),
            stretch: request.stretch(),
            language: request.language().cloned(),
        };
        engine.context_snapshot = Some(snapshot);
        for (index, slot) in fallbacks.iter().enumerate() {
            engine.push_face_slot(Arc::clone(slot)).map_err(|error| {
                format!(
                    "font catalog fallback slot {} rejected for family '{}': {error}",
                    index + 1,
                    request.family().as_str()
                )
            })?;
        }
        Ok(engine)
    }

    /// 设置进入 shaped cache identity 的字体请求轴（测试/集成入口）。
    #[doc(hidden)]
    pub fn with_font_selection(
        mut self,
        family: FontFamily,
        weight: FontWeight,
        style: FontStyle,
    ) -> Self {
        self.selection.family = family;
        self.selection.weight = weight;
        self.selection.style = style;
        self
    }

    /// 设置引擎请求语言并清空与旧语言相关的解析缓存。
    ///
    /// 生产构造应通过 [`Self::from_font_context_with_request`] 固定语言；
    /// 本方法用于测试和受控重建，不会重新排序已有 face 链。
    #[doc(hidden)]
    pub fn with_font_language(mut self, language: Option<FontLanguage>) -> Self {
        self.selection.language = language;
        self.invalidate_faces();
        self
    }

    /// 主 face 所属上下文身份。
    #[doc(hidden)]
    pub fn font_context_identity(&self) -> FontContextIdentity {
        self.faces[0].id().context()
    }

    /// 把当前字体链重绑到 backend 的字体上下文身份。
    ///
    /// 保留资源快照、collection face index 与 metrics，只替换
    /// `ResolvedFaceId.context`。成功时清空与旧身份关联的解析/图集缓存。
    #[doc(hidden)]
    pub fn rebind_font_context(
        &mut self,
        identity: FontContextIdentity,
    ) -> Result<(), FaceSlotError> {
        if self.faces.is_empty() {
            return Err(FaceSlotError::ContextMismatch);
        }
        if self.font_context_identity() == identity {
            return Ok(());
        }
        let faces = self
            .faces
            .iter()
            .map(|slot| Arc::new(slot.with_context(identity)))
            .collect();
        self.faces = faces;
        self.styled_face_chains
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
        self.invalidate_faces();
        Ok(())
    }

    /// 进入 shaped cache key 的完整引擎侧身份。
    ///
    /// script 由 `text` + 基础方向在 shaping 内部推导，features 固定为空，
    /// 二者没有独立维度；文本与方向本身已在 cache key 中，因此不在此伪造指纹。
    #[doc(hidden)]
    pub fn shaping_identity(&self) -> ShapingIdentity {
        ShapingIdentity {
            face_set: self.face_set_fingerprint(),
            request: self.request_fingerprint(),
            variation: self.variation_fingerprint(),
        }
    }

    /// 是否具备逐调用请求选面所需的不可变上下文快照。
    #[doc(hidden)]
    pub fn styled_font_selection_supported(&self) -> bool {
        self.context_snapshot.is_some()
    }

    /// 按完整请求解析有序候选 face 链（有界缓存，按请求值比较）。
    ///
    /// 候选顺序来自构造时冻结的同一份 `FontContextSnapshot`：主字族、显式
    /// fallback、语言级 exact/parent 回退与全局回退。上下文被 rebind 时只替换
    /// `ResolvedFaceId.context`，不改变资源、collection face 或变体。
    fn resolved_face_chain(&self, request: &FontSelectionRequest) -> Option<Arc<[Arc<FaceSlot>]>> {
        let snapshot = self.context_snapshot.as_ref()?;
        {
            let cache = self
                .styled_face_chains
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(entry) = cache.iter().find(|entry| &entry.request == request) {
                return Some(Arc::clone(&entry.faces));
            }
        }
        let resolver = FontResolver::new(snapshot.catalog().as_ref(), snapshot.policy());
        let candidates = resolver.candidates_for_request(request);
        if candidates.is_empty() {
            return None;
        }
        let identity = self.font_context_identity();
        let faces: Arc<[Arc<FaceSlot>]> = candidates
            .into_iter()
            .map(|slot| {
                if slot.id().context() == identity {
                    slot
                } else {
                    Arc::new(slot.with_context(identity))
                }
            })
            .collect::<Vec<_>>()
            .into();
        let retained_bytes = StyledFaceChainEntry::retained_bytes_for(request, &faces);
        if retained_bytes > STYLED_FACE_CHAIN_ENTRY_MAX_BYTES.min(STYLED_FACE_CHAIN_CACHE_MAX_BYTES)
        {
            return Some(faces);
        }
        let mut cache = self
            .styled_face_chains
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(existing) = cache.iter().find(|entry| &entry.request == request) {
            return Some(Arc::clone(&existing.faces));
        }
        let mut total_bytes = cache.iter().fold(0usize, |total, entry| {
            total.saturating_add(entry.retained_bytes())
        });
        while !cache.is_empty()
            && (cache.len() >= STYLED_FACE_CHAIN_CACHE_CAPACITY
                || total_bytes.saturating_add(retained_bytes) > STYLED_FACE_CHAIN_CACHE_MAX_BYTES)
        {
            let removed = cache.remove(0);
            total_bytes = total_bytes.saturating_sub(removed.retained_bytes());
        }
        cache.push(StyledFaceChainEntry {
            request: request.clone(),
            faces: Arc::clone(&faces),
        });
        Some(faces)
    }

    /// 按完整请求解析有序候选 face 链。
    #[doc(hidden)]
    pub fn font_selection_faces(
        &self,
        request: &FontSelectionRequest,
    ) -> Option<Vec<Arc<FaceSlot>>> {
        self.resolved_face_chain(request)
            .map(|chain| chain.iter().cloned().collect())
    }

    /// 按完整请求返回请求候选链内第 `face` 个 shaping face。
    ///
    /// `ShapingFace` 的字节借用来自构造时冻结的 catalog 快照，精确身份来自
    /// 经当前上下文身份重绑后的请求槽；两者在资源、collection face 与
    /// variation 上必须一一对应，避免 rebind 后返回悬空或过期身份。
    #[doc(hidden)]
    pub fn shaping_face_styled(
        &self,
        request: &FontSelectionRequest,
        face: u16,
    ) -> Option<ShapingFace<'_>> {
        let snapshot = self.context_snapshot.as_ref()?;
        let chain = self.resolved_face_chain(request)?;
        let target = chain.get(face as usize)?;
        let source = snapshot.catalog().faces().find(|slot| {
            slot.id().resource() == target.id().resource()
                && slot.face_index() == target.face_index()
                && slot.id().variation() == target.id().variation()
        })?;
        Some(
            ShapingFace::with_resolved_face(source.data(), source.face_index(), target.id())
                .with_language(request.language().map(FontLanguage::as_str)),
        )
    }

    /// 按调用级请求返回主 face 的规范逻辑像素度量。
    #[doc(hidden)]
    pub fn primary_font_metrics_styled(
        &self,
        request: &FontSelectionRequest,
        size_px: f32,
    ) -> Option<FontMetrics> {
        let chain = self.resolved_face_chain(request)?;
        chain
            .first()
            .map(|slot| slot.metrics().to_logical_px(size_px))
    }

    /// 按调用级请求返回请求候选链内某个 fallback 槽的规范度量。
    #[doc(hidden)]
    pub fn font_metrics_for_face_styled(
        &self,
        request: &FontSelectionRequest,
        face: u16,
        size_px: f32,
    ) -> Option<FontMetrics> {
        let chain = self.resolved_face_chain(request)?;
        chain
            .get(face as usize)
            .map(|slot| slot.metrics().to_logical_px(size_px))
    }

    /// 按调用级请求返回参与 shaped cache 的引擎侧身份。
    ///
    /// 与固定引擎身份不同，这里包含显式 fallback 列表与全部请求轴；实际候选
    /// 链的完整 `ResolvedFaceId` 顺序也进入 `face_set`。
    #[doc(hidden)]
    pub fn shaping_identity_styled(&self, request: &FontSelectionRequest) -> ShapingIdentity {
        let Some(chain) = self.resolved_face_chain(request) else {
            return ShapingIdentity::default();
        };
        ShapingIdentity {
            face_set: Self::face_set_fingerprint_for(&chain),
            request: Self::request_fingerprint_for(request),
            variation: Self::variation_fingerprint_for(&chain),
        }
    }

    /// 主 face 的规范逻辑像素度量（与 shaping / rasterization 同一 `FaceSlot`）。
    #[doc(hidden)]
    pub fn primary_font_metrics(&self, size_px: f32) -> Option<FontMetrics> {
        self.faces
            .first()
            .map(|slot| slot.metrics().to_logical_px(size_px))
    }

    /// 指定 fallback slot 的规范逻辑像素度量。
    ///
    /// 与 [`Self::primary_font_metrics`] 使用同一条 `FaceSlot::metrics()` 路径；
    /// slot 越界时返回 `None`，调用方按“该面没有可报告度量”处理。
    #[doc(hidden)]
    pub fn font_metrics_for_face(&self, face: u16, size_px: f32) -> Option<FontMetrics> {
        self.faces
            .get(face as usize)
            .map(|slot| slot.metrics().to_logical_px(size_px))
    }

    /// 指定 fallback slot 对应的 collection face index。
    #[doc(hidden)]
    pub fn font_face_index_for(&self, face: u16) -> Option<u32> {
        self.face_slot(face).map(|slot| slot.face_index())
    }

    /// 指定图集边长构造（**测试用**：用来制造"装不下"以强制触发驱逐）。
    pub fn with_atlas_size(
        data: Vec<u8>,
        size_px: f32,
        cell: Size,
        atlas_size: u32,
    ) -> Result<Self, String> {
        let mut e = Self::new(data, size_px, cell)?;
        e.atlas_size = atlas_size.max(64);
        e.atlas = vec![0; (e.atlas_size * e.atlas_size * 4) as usize];
        e.packer = SkylinePacker::new(e.atlas_size);
        Ok(e)
    }

    /// 当前图集边长（验收用）。
    pub fn atlas_dim(&self) -> u32 {
        self.atlas_size
    }

    /// 字形占用的格数。
    ///
    /// **与 legacy 同一来源**：`y901_core::char_width`。
    /// 这是格契约，不能按字体 advance 反推——否则排版会与 DirectWrite 路径不一致。
    pub fn cell_span(&self, ch: char) -> u32 {
        y901_core::char_width(ch) as u32
    }

    /// 主字体中 `ch` 的 advance（字体单位）。
    ///
    /// 第一次查询仍要解析字体；之后走原子直映射缓存。缓存的是**字体单位**
    /// 而不是像素值，所以同一个字符在不同字号下都能复用。
    fn advance_units_of(&self, ch: char) -> Option<f32> {
        let tag = ch as u32 + 1;
        let slot = (ch as u32).wrapping_mul(0x9E37_79B1) as usize & (ADVANCE_CACHE_SLOTS - 1);
        let packed = self.advance_cache[slot].load(Ordering::Relaxed);
        if (packed >> 32) as u32 == tag {
            let bits = packed as u32;
            return (bits != u32::MAX).then(|| f32::from_bits(bits));
        }
        let primary = &self.faces[0];
        let units = crate::font_engine::glyph_advance_units_in_face_variation(
            primary.data(),
            primary.face_index(),
            ch,
            primary.id().variation(),
        );
        let bits = units.map(f32::to_bits).unwrap_or(u32::MAX);
        self.advance_cache[slot].store(((tag as u64) << 32) | bits as u64, Ordering::Relaxed);
        units
    }

    /// `ch` 实际命中 face 的 `(advance 字体单位, units_per_em)`。
    ///
    /// 主 face 命中继续复用无锁原子缓存，且缩放公式保持
    /// `units * px / primary_upem` 的原始求值顺序，避免亚像素结果位级漂移。
    /// 主 face 缺字时沿回退链解析，回退面的 advance 必须用该 face 自己的
    /// `units_per_em` 换算，不能沿用主 face 的比例。
    fn advance_metrics_of(&self, ch: char) -> Option<(f32, f32)> {
        if let Some(units) = self.advance_units_of(ch) {
            return Some((units, self.units_per_em));
        }
        let face = self.face_for(ch)?;
        if face == 0 {
            return None;
        }
        let slot = self.face_slot(face)?;
        let units = crate::font_engine::glyph_advance_units_in_face_variation(
            slot.data(),
            slot.face_index(),
            ch,
            slot.id().variation(),
        )?;
        let upem = f32::from(slot.metrics().units_per_em().max(1));
        Some((units, upem))
    }

    /// **预取**：把一批字符的 **phase 0** 字形提前光栅化并入图集。
    ///
    /// 用途：滚动前把"即将进入视口的 1~2 行"热好，避免滚动时现场光栅化造成的顿挫。
    /// 为什么只预取 phase 0：亚像素相位依赖真实 pen 位置，预取时还不知道；
    /// 4 相位应由**可见行**在绘制时按需生成（C 方案）。
    ///
    /// 返回：新增的字形数。
    pub fn prefetch(&mut self, chars: &[char]) -> usize {
        let mut added = 0usize;
        for ch in chars {
            if let Some(gk) = self.key_of(*ch) {
                let Some(key) = self.glyph_cache_key_for_glyph_key(gk, 0, self.px_key()) else {
                    continue;
                };
                if self.cache.contains_key(&key) {
                    continue;
                }
            }
            if self.glyph_phased(*ch, 0).is_some() {
                added += 1;
            }
        }
        added
    }

    /// **指定字体面**的字形 id（face 0 = 主字体，1.. = 回退链）。
    fn gid_of_in(&self, face: u16, ch: char) -> Option<u16> {
        let slot = self.face_slot(face)?;
        crate::font_engine::glyph_id_of_in_face(slot.data(), slot.face_index(), ch)
    }

    /// 可用于“能画”判定的字形 id；glyph 0 不算有效覆盖。
    fn renderable_gid_of_in(&self, face: u16, ch: char) -> Option<u16> {
        self.gid_of_in(face, ch).filter(|glyph| *glyph != 0)
    }

    /// 该 slot 的 cmap 是否给 `ch` 一个非零直映射。
    ///
    /// 这里刻意不查缺字替身表：rustybuzz 按原码点 shaping，替身字符不能作为
    /// “完整覆盖该 cluster”的证据。
    fn slot_covers_cmap(slot: &FaceSlot, ch: char) -> bool {
        crate::font_engine::cmap_gid_of_in_face(slot.data(), slot.face_index(), ch).is_some()
    }

    /// 取某个面的字体字节（越界返回 `None`）。
    fn face_data(&self, face: u16) -> Option<&[u8]> {
        self.face_slot(face).map(|slot| slot.data().as_ref())
    }

    /// 取某个 fallback slot 对应的已验证 face。
    #[doc(hidden)]
    pub fn face_slot(&self, face: u16) -> Option<&Arc<FaceSlot>> {
        self.faces.get(face as usize)
    }

    fn face_for_resolved_id(&self, face_id: &ResolvedFaceId) -> Option<&Arc<FaceSlot>> {
        self.faces.iter().find(|slot| slot.id() == face_id)
    }

    fn cache_key_for(&self, face: &FaceSlot, glyph: u32, phase: u8, px: u32) -> GlyphCacheKey {
        GlyphCacheKey {
            face: face.id().clone(),
            glyph,
            phase: phase & 3,
            px,
        }
    }

    fn glyph_cache_key_for_glyph_key(
        &self,
        key: GlyphKey,
        phase: u8,
        px: u32,
    ) -> Option<GlyphCacheKey> {
        let face = self.face_slot(key.face)?;
        Some(self.cache_key_for(face, key.glyph, phase, px))
    }

    fn rasterize_face_gid(
        &self,
        face_id: &ResolvedFaceId,
        glyph: u32,
        size_px: f32,
        phase: u8,
    ) -> Option<GlyphBitmap> {
        let slot = self.face_for_resolved_id(face_id)?;
        let gid = u16::try_from(glyph).ok()?;
        crate::font_engine::rasterize_gid_phased_in_face_variation(
            slot.data(),
            slot.face_index(),
            gid,
            size_px,
            phase,
            slot.id().variation(),
        )
    }

    /// **覆盖 `ch` 的第一个字体面**（0 = 主字体，1.. = 回退链）。
    ///
    /// 返回 `None` = 整条链都没有这个字形（调用方应画 .notdef 或跳过）。
    pub fn face_for(&self, ch: char) -> Option<u16> {
        if self.renderable_gid_of_in(0, ch).is_some() {
            return Some(0);
        }
        (1..self.faces.len().min(usize::from(u16::MAX) + 1))
            .map(|i| i as u16)
            .find(|f| self.renderable_gid_of_in(*f, ch).is_some())
    }

    /// **覆盖整个 grapheme cluster 的第一个字体面**。
    ///
    /// 只有单一 face 同时覆盖簇内所有需要 cmap 的标量时才返回 `Some`。
    /// ZWJ、VS 与控制符不参与覆盖判定；组合记号、emoji 修饰符等可见字符必须参与。
    /// 没有完整覆盖时返回 `None`，绝不再静默退回基字所在 face；缺字渲染面由
    /// [`Self::resolve_cluster`] 单独选择并保留诊断。
    pub fn face_for_cluster(&self, cluster: &str) -> Option<u16> {
        let resolution = self.resolve_cluster(cluster)?;
        matches!(resolution.coverage(), ClusterCoverage::FullyCovered { .. })
            .then_some(resolution.render_slot())
    }

    /// 解析完整 cluster 的 cmap 覆盖结论与确定性缺字渲染面。
    ///
    /// 返回两个彼此独立的维度：
    /// - `coverage` 只回答是否有单一 face 完整覆盖，以及完整序列是否通过
    ///   shaping 序列探测；
    /// - `render_slot` / `render_face` 只是缺字时仍能确定性出图的选择。
    ///
    /// 当没有完整覆盖时，渲染面优先选第一个覆盖基字的 face，否则选主 face。
    /// 整个 cluster 始终只使用这一个面，不拆分组合记号或 emoji 序列。
    #[doc(hidden)]
    pub fn resolve_cluster(&self, cluster: &str) -> Option<ClusterResolution> {
        let selection = FaceSelection {
            faces: &self.faces,
            language: self.selection.language.as_ref(),
        };
        self.resolve_cluster_with_selection(selection, cluster)
    }

    fn resolve_cluster_with_selection(
        &self,
        selection: FaceSelection<'_>,
        cluster: &str,
    ) -> Option<ClusterResolution> {
        let primary = selection.faces.first()?;
        let primary_face = primary.id().clone();
        let required = Self::required_glyph_chars(cluster);
        let base = required
            .first()
            .copied()
            .or_else(|| cluster.chars().next())?;
        let candidate_faces = self.candidate_faces(selection.faces, &required);
        let missing_anywhere = self.missing_anywhere(selection.faces, &required);

        if let Some(choice) = fallback::choose_full_face(
            selection.faces.len(),
            &required,
            |slot, ch| Self::slot_covers_cmap(&selection.faces[slot], ch),
            |slot| self.sequence_supported(&selection.faces[slot], cluster, selection.language),
        ) {
            return match choice {
                FullFaceChoice::Covered { slot } => {
                    let face = selection.faces[slot].id().clone();
                    fallback::build_resolution(
                        ClusterCoverage::FullyCovered { face: face.clone() },
                        primary_face,
                        candidate_faces,
                        slot,
                        face,
                        Vec::new(),
                    )
                }
                FullFaceChoice::SequenceUnsupported { slot } => {
                    let face = selection.faces[slot].id().clone();
                    fallback::build_resolution(
                        ClusterCoverage::SequenceUnsupported { face: face.clone() },
                        primary_face,
                        candidate_faces,
                        slot,
                        face,
                        missing_anywhere,
                    )
                }
            };
        }

        let base_index = selection
            .faces
            .iter()
            .position(|slot| Self::slot_covers_cmap(slot, base));
        let render_slot = base_index.unwrap_or(0);
        let render = &selection.faces[render_slot];
        let missing: Vec<char> = required
            .iter()
            .copied()
            .filter(|ch| !Self::slot_covers_cmap(render, *ch))
            .collect();
        let coverage = if base_index.is_some() {
            ClusterCoverage::PartiallyCovered {
                face: render.id().clone(),
                missing,
            }
        } else {
            ClusterCoverage::Missing { missing }
        };
        fallback::build_resolution(
            coverage,
            primary_face,
            candidate_faces,
            render_slot,
            render.id().clone(),
            missing_anywhere,
        )
    }

    /// 在完整文本上下文中解析一个 grapheme cluster 的 fallback 选择。
    ///
    /// 除了单簇 cmap/序列判定外，本方法还会：
    /// - 以扩展字素簇为最小 fallback 单元；
    /// - 在 Bidi 视觉 run 内按脚本上下文分组；
    /// - 对 Arabic joining run 与 Indic 保守上下文固定单个 face；
    /// - 当无单一面覆盖整个复杂上下文时返回 `ContextUnsafe`，而不是中途切面；
    /// - 复用有界 fallback 计划缓存，并在字体链变化时整体失效。
    #[doc(hidden)]
    pub fn resolve_cluster_in_text(
        &self,
        text: &str,
        range: Range<usize>,
    ) -> Option<ClusterResolution> {
        let selection = FaceSelection {
            faces: &self.faces,
            language: self.selection.language.as_ref(),
        };
        let runs: Vec<(Range<usize>, bool)> = crate::text::visual_runs(text)
            .into_iter()
            .map(|run| (run.range, run.rtl))
            .collect();
        self.resolve_cluster_in_visual_runs(selection, text, &runs, range)
    }

    /// 在完整文本上下文中按调用级请求解析一个 grapheme cluster。
    #[doc(hidden)]
    pub fn resolve_cluster_in_text_styled(
        &self,
        request: &FontSelectionRequest,
        text: &str,
        range: Range<usize>,
    ) -> Option<ClusterResolution> {
        let chain = self.resolved_face_chain(request)?;
        let selection = FaceSelection {
            faces: &chain,
            language: request.language(),
        };
        let runs: Vec<(Range<usize>, bool)> = crate::text::visual_runs(text)
            .into_iter()
            .map(|run| (run.range, run.rtl))
            .collect();
        self.resolve_cluster_in_visual_runs(selection, text, &runs, range)
    }

    /// 在调用方提供的 visual runs 上下文中解析 cluster（P2.6）。
    #[cfg(feature = "shaping")]
    #[doc(hidden)]
    pub fn resolve_cluster_in_text_with_runs(
        &self,
        text: &str,
        runs: &[crate::text::ShapingRun],
        range: Range<usize>,
    ) -> Option<ClusterResolution> {
        let runs: Vec<(Range<usize>, bool)> = runs
            .iter()
            .map(|run| (run.range.clone(), run.rtl))
            .collect();
        let selection = FaceSelection {
            faces: &self.faces,
            language: self.selection.language.as_ref(),
        };
        self.resolve_cluster_in_visual_runs(selection, text, &runs, range)
    }

    /// 在调用方视觉 run 上下文中按调用级请求解析 cluster。
    #[cfg(feature = "shaping")]
    #[doc(hidden)]
    pub fn resolve_cluster_in_text_with_runs_styled(
        &self,
        request: &FontSelectionRequest,
        text: &str,
        runs: &[crate::text::ShapingRun],
        range: Range<usize>,
    ) -> Option<ClusterResolution> {
        let chain = self.resolved_face_chain(request)?;
        let selection = FaceSelection {
            faces: &chain,
            language: request.language(),
        };
        let runs: Vec<(Range<usize>, bool)> = runs
            .iter()
            .map(|run| (run.range.clone(), run.rtl))
            .collect();
        self.resolve_cluster_in_visual_runs(selection, text, &runs, range)
    }

    /// 按显式基础方向推导 visual runs 后解析 cluster（P2.6）。
    #[cfg(feature = "shaping")]
    #[doc(hidden)]
    pub fn resolve_cluster_in_text_directional(
        &self,
        text: &str,
        direction: y901_ui::TextDirection,
        range: Range<usize>,
    ) -> Option<ClusterResolution> {
        let runs: Vec<(Range<usize>, bool)> = crate::text::visual_runs_with_base(text, direction)
            .into_iter()
            .map(|run| (run.range, run.rtl))
            .collect();
        let selection = FaceSelection {
            faces: &self.faces,
            language: self.selection.language.as_ref(),
        };
        self.resolve_cluster_in_visual_runs(selection, text, &runs, range)
    }

    /// 按显式基础方向与调用级请求解析 cluster。
    #[cfg(feature = "shaping")]
    #[doc(hidden)]
    pub fn resolve_cluster_in_text_directional_styled(
        &self,
        request: &FontSelectionRequest,
        text: &str,
        direction: y901_ui::TextDirection,
        range: Range<usize>,
    ) -> Option<ClusterResolution> {
        let chain = self.resolved_face_chain(request)?;
        let selection = FaceSelection {
            faces: &chain,
            language: request.language(),
        };
        let runs: Vec<(Range<usize>, bool)> = crate::text::visual_runs_with_base(text, direction)
            .into_iter()
            .map(|run| (run.range, run.rtl))
            .collect();
        self.resolve_cluster_in_visual_runs(selection, text, &runs, range)
    }

    fn resolve_cluster_in_visual_runs(
        &self,
        selection: FaceSelection<'_>,
        text: &str,
        visual_runs: &[(Range<usize>, bool)],
        range: Range<usize>,
    ) -> Option<ClusterResolution> {
        let cluster = text.get(range.clone())?;
        if cluster.is_empty() || selection.faces.is_empty() {
            return None;
        }
        let plan = self.fallback_plan(selection, text, visual_runs)?;
        if let Some(planned) = plan.iter().find(|planned| planned.range == range) {
            return Some(planned.resolution.clone());
        }
        if let Some(planned) = plan
            .iter()
            .find(|planned| planned.range.start <= range.start && range.end <= planned.range.end)
        {
            // 一个扩展字素簇被 Bidi visual run 边界切成多个 fragment 时，
            // 每个 fragment 必须沿用整簇已经确定的 face/覆盖结论，而不是
            // 把 fragment 当成新簇重新解析。
            return Some(planned.resolution.clone());
        }
        self.resolve_cluster_with_selection(selection, cluster)
    }

    fn required_glyph_chars(cluster: &str) -> Vec<char> {
        cluster
            .chars()
            .filter(|ch| Self::coverage_requires_glyph(*ch))
            .collect()
    }

    fn candidate_faces(&self, faces: &[Arc<FaceSlot>], required: &[char]) -> Vec<ResolvedFaceId> {
        faces
            .iter()
            .filter(|slot| required.iter().any(|ch| Self::slot_covers_cmap(slot, *ch)))
            .map(|slot| slot.id().clone())
            .collect()
    }

    fn missing_anywhere(&self, faces: &[Arc<FaceSlot>], required: &[char]) -> Vec<char> {
        required
            .iter()
            .copied()
            .filter(|ch| !faces.iter().any(|slot| Self::slot_covers_cmap(slot, *ch)))
            .collect()
    }

    fn lock_fallback_plans(&self) -> std::sync::MutexGuard<'_, Vec<FallbackPlanEntry>> {
        self.fallback_plans
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_sequence_cache(&self) -> std::sync::MutexGuard<'_, HashMap<SequenceSupportKey, bool>> {
        self.sequence_support_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[cfg(feature = "shaping")]
    fn lock_script_layout_cache(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<(ResolvedFaceId, Script), bool>> {
        self.script_layout_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn plan_entry_matches_faces(entry: &FallbackPlanEntry, faces: &[Arc<FaceSlot>]) -> bool {
        entry.faces.len() == faces.len()
            && entry
                .faces
                .iter()
                .zip(faces)
                .all(|(cached, face)| cached == face.id())
    }

    fn plan_entry_matches(
        entry: &FallbackPlanEntry,
        selection: FaceSelection<'_>,
        text: &str,
        visual_runs: &[(Range<usize>, bool)],
    ) -> bool {
        entry.text == text
            && entry.runs.len() == visual_runs.len()
            && entry
                .runs
                .iter()
                .zip(visual_runs)
                .all(|(cached, actual)| cached == actual)
            && entry.language.as_ref() == selection.language
            && Self::plan_entry_matches_faces(entry, selection.faces)
    }

    fn fallback_plan(
        &self,
        selection: FaceSelection<'_>,
        text: &str,
        visual_runs: &[(Range<usize>, bool)],
    ) -> Option<Arc<[PlannedFallbackCluster]>> {
        {
            let cache = self.lock_fallback_plans();
            if let Some(entry) = cache
                .iter()
                .find(|entry| Self::plan_entry_matches(entry, selection, text, visual_runs))
            {
                return Some(Arc::clone(&entry.plan));
            }
        }
        let plan = self.build_fallback_plan(selection, text, visual_runs)?;
        let faces: Vec<ResolvedFaceId> = selection
            .faces
            .iter()
            .map(|slot| slot.id().clone())
            .collect();
        let retained_bytes = FallbackPlanEntry::retained_bytes_for(
            text,
            visual_runs,
            &faces,
            selection.language,
            &plan,
        );
        if retained_bytes <= FALLBACK_PLAN_ENTRY_MAX_BYTES.min(FALLBACK_PLAN_CACHE_MAX_BYTES) {
            let mut cache = self.lock_fallback_plans();
            if !cache
                .iter()
                .any(|entry| Self::plan_entry_matches(entry, selection, text, visual_runs))
            {
                let mut total_bytes = cache.iter().fold(0usize, |total, entry| {
                    total.saturating_add(entry.retained_bytes())
                });
                while !cache.is_empty()
                    && (cache.len() >= FALLBACK_PLAN_CACHE_CAPACITY
                        || total_bytes.saturating_add(retained_bytes)
                            > FALLBACK_PLAN_CACHE_MAX_BYTES)
                {
                    let removed = cache.remove(0);
                    total_bytes = total_bytes.saturating_sub(removed.retained_bytes());
                }
                cache.push(FallbackPlanEntry {
                    text: text.to_owned(),
                    runs: visual_runs.to_vec(),
                    faces,
                    language: selection.language.cloned(),
                    plan: Arc::clone(&plan),
                });
            }
        }
        Some(plan)
    }

    fn build_fallback_plan(
        &self,
        selection: FaceSelection<'_>,
        text: &str,
        visual_runs: &[(Range<usize>, bool)],
    ) -> Option<Arc<[PlannedFallbackCluster]>> {
        if selection.faces.is_empty() {
            return None;
        }
        let visual_run_ranges: Vec<Range<usize>> = visual_runs
            .iter()
            .map(|(range, _rtl)| range.clone())
            .collect();
        let analysis = fallback::analyze_text(text, &visual_run_ranges);
        let mut planned = Vec::with_capacity(analysis.clusters.len());
        for segment in &analysis.segments {
            let complex = matches!(
                segment.context,
                FallbackContext::Joining | FallbackContext::Indic(_)
            );
            let chosen_slot = if complex {
                self.choose_context_face(selection, text, &analysis.clusters, segment)
            } else {
                0
            };
            for &cluster_index in &segment.cluster_indices {
                let cluster = &analysis.clusters[cluster_index];
                let cluster_text = &text[cluster.range.clone()];
                let resolution = if complex {
                    self.resolve_cluster_for_context(selection, cluster_text, chosen_slot, true)?
                } else {
                    self.resolve_cluster_with_selection(selection, cluster_text)?
                };
                planned.push(PlannedFallbackCluster {
                    range: cluster.range.clone(),
                    resolution,
                });
            }
        }
        Some(Arc::from(planned))
    }

    fn choose_context_face(
        &self,
        selection: FaceSelection<'_>,
        text: &str,
        clusters: &[FallbackCluster],
        segment: &FallbackSegment,
    ) -> usize {
        let mut required: Vec<char> = Vec::new();
        for &index in &segment.cluster_indices {
            for ch in &clusters[index].required {
                if !required.contains(ch) {
                    required.push(*ch);
                }
            }
        }
        let mut best_slot = 0usize;
        let mut best_score = (usize::MAX, usize::MAX);
        for (slot, face) in selection.faces.iter().enumerate() {
            let missing = required
                .iter()
                .filter(|ch| !Self::slot_covers_cmap(face, **ch))
                .count();
            let unsupported = segment
                .cluster_indices
                .iter()
                .filter(|&&index| {
                    let cluster = &clusters[index];
                    cluster
                        .required
                        .iter()
                        .all(|ch| Self::slot_covers_cmap(face, *ch))
                        && !self.sequence_supported(
                            face,
                            &text[cluster.range.clone()],
                            selection.language,
                        )
                })
                .count();
            let score = (missing, unsupported);
            if score < best_score {
                best_score = score;
                best_slot = slot;
                if score == (0, 0) {
                    break;
                }
            }
        }
        best_slot
    }

    fn resolve_cluster_for_context(
        &self,
        selection: FaceSelection<'_>,
        cluster: &str,
        slot: usize,
        context_safe: bool,
    ) -> Option<ClusterResolution> {
        let primary = selection.faces.first()?;
        let render = selection.faces.get(slot)?;
        let primary_face = primary.id().clone();
        let required = Self::required_glyph_chars(cluster);
        let base = required
            .first()
            .copied()
            .or_else(|| cluster.chars().next())?;
        let candidate_faces = self.candidate_faces(selection.faces, &required);
        let missing_anywhere = self.missing_anywhere(selection.faces, &required);

        if required
            .iter()
            .all(|ch| Self::slot_covers_cmap(render, *ch))
        {
            let face = render.id().clone();
            let coverage = if self.sequence_supported(render, cluster, selection.language) {
                ClusterCoverage::FullyCovered { face: face.clone() }
            } else {
                ClusterCoverage::SequenceUnsupported { face: face.clone() }
            };
            return fallback::build_resolution(
                coverage,
                primary_face,
                candidate_faces,
                slot,
                face,
                missing_anywhere,
            );
        }

        if context_safe
            && matches!(
                fallback::choose_full_face(
                    selection.faces.len(),
                    &required,
                    |index, ch| Self::slot_covers_cmap(&selection.faces[index], ch),
                    |index| {
                        self.sequence_supported(
                            &selection.faces[index],
                            cluster,
                            selection.language,
                        )
                    },
                ),
                Some(FullFaceChoice::Covered { .. })
            )
        {
            return fallback::build_resolution(
                ClusterCoverage::ContextUnsafe {
                    reason: ContextUnsafeReason::ComplexScriptContext,
                },
                primary_face,
                candidate_faces,
                slot,
                render.id().clone(),
                missing_anywhere,
            );
        }

        let missing: Vec<char> = required
            .iter()
            .copied()
            .filter(|ch| !Self::slot_covers_cmap(render, *ch))
            .collect();
        let coverage = if Self::slot_covers_cmap(render, base) {
            ClusterCoverage::PartiallyCovered {
                face: render.id().clone(),
                missing,
            }
        } else {
            ClusterCoverage::Missing { missing }
        };
        fallback::build_resolution(
            coverage,
            primary_face,
            candidate_faces,
            slot,
            render.id().clone(),
            missing_anywhere,
        )
    }

    fn needs_sequence_probe(cluster: &str) -> bool {
        if cluster.chars().any(Self::is_variation_selector) {
            return true;
        }
        if fallback::is_emoji_sequence_cluster(cluster) {
            return true;
        }
        if Self::required_glyph_chars(cluster).len() > 1 {
            return true;
        }
        let Some(script) = fallback::dominant_script(cluster) else {
            return false;
        };
        crate::text::script::is_joining_script(script)
            || crate::text::script::is_indic_script(script)
    }

    fn sequence_supported(
        &self,
        slot: &FaceSlot,
        cluster: &str,
        language: Option<&FontLanguage>,
    ) -> bool {
        if !Self::needs_sequence_probe(cluster) {
            return true;
        }
        let key = SequenceSupportKey {
            face: slot.id().clone(),
            cluster: cluster.to_owned(),
            language: language.cloned(),
        };
        let cacheable = key.retained_bytes() <= SEQUENCE_SUPPORT_KEY_MAX_BYTES;
        let cached = if cacheable {
            self.lock_sequence_cache().get(&key).copied()
        } else {
            None
        };
        if let Some(value) = cached {
            return value;
        }
        let supported = self.probe_sequence_support(slot, cluster, language);
        if cacheable {
            let mut cache = self.lock_sequence_cache();
            if cache.len() >= SEQUENCE_SUPPORT_CACHE_CAPACITY {
                cache.clear();
            }
            cache.insert(key, supported);
        }
        supported
    }

    #[cfg(feature = "shaping")]
    fn probe_sequence_support(
        &self,
        slot: &FaceSlot,
        cluster: &str,
        language: Option<&FontLanguage>,
    ) -> bool {
        let script = fallback::dominant_script(cluster).unwrap_or(Script::Common);
        let context = crate::text::ShapeContext {
            rtl: fallback::is_rtl_script(script),
            script,
        };
        let face = ShapingFace::with_resolved_face(slot.data(), slot.face_index(), slot.id())
            .with_language(language.map(FontLanguage::as_str));
        if cluster.chars().any(Self::is_variation_selector)
            && Self::variation_selector_mapping_supported(slot, cluster)
        {
            return true;
        }
        if fallback::is_emoji_sequence_cluster(cluster) {
            let Some(run) = Self::shape_sequence_probe(&face, cluster, context) else {
                return false;
            };
            return Self::emoji_sequence_changes_output(&face, cluster, &run, context);
        }
        if cluster.chars().any(Self::is_variation_selector) {
            let Some(run) = Self::shape_sequence_probe(&face, cluster, context) else {
                return false;
            };
            let joined = Self::without_invisible_glyphs(Self::normalised_glyph_signature(&run));
            let required = Self::required_glyph_chars(cluster);
            let Some(independent) = Self::independent_probe_signature(&face, &required, context)
            else {
                return false;
            };
            let independent = Self::without_invisible_glyphs(independent);
            return !Self::glyph_signatures_match(&joined, &independent);
        }
        if !crate::text::script::is_complex_script(script) {
            return true;
        }
        if !self.sequence_script_layout_supported(slot, script) {
            return false;
        }
        let required = Self::required_glyph_chars(cluster);
        if required.len() > 1 {
            let Some(run) = Self::shape_sequence_probe(&face, cluster, context) else {
                return false;
            };
            let joined = Self::normalised_glyph_signature(&run);
            let Some(independent) = Self::independent_probe_signature(&face, &required, context)
            else {
                return true;
            };
            return !Self::glyph_signatures_match(&joined, &independent);
        }
        let Some(ch) = required.first().copied().or_else(|| cluster.chars().next()) else {
            return false;
        };
        let mut saw_probe = false;
        let mut check = |chars: &[char]| -> bool {
            let mut text = String::with_capacity(chars.len() * 4);
            text.extend(chars.iter().copied());
            let Some(differs) = Self::probe_context_changes(&face, &text, chars, context) else {
                return false;
            };
            saw_probe = true;
            differs
        };
        if crate::text::script::is_joining_script(script) && check(&[ch, ch]) {
            return true;
        }
        for seed in crate::text::script::probe_seeds(script) {
            if *seed == ch || !Self::slot_covers_cmap(slot, *seed) {
                continue;
            }
            if check(&[*seed, ch]) || check(&[ch, *seed]) {
                return true;
            }
        }
        if let Some(virama) = crate::text::script::probe_virama(script) {
            if virama != ch && Self::slot_covers_cmap(slot, virama) {
                for seed in crate::text::script::probe_seeds(script) {
                    if *seed == virama || !Self::slot_covers_cmap(slot, *seed) {
                        continue;
                    }
                    if check(&[ch, virama, *seed]) || check(&[*seed, virama, ch]) {
                        return true;
                    }
                }
                if check(&[ch, virama, ch]) {
                    return true;
                }
            }
        }
        saw_probe
    }

    #[cfg(feature = "shaping")]
    fn shape_sequence_probe(
        face: &ShapingFace<'_>,
        text: &str,
        context: crate::text::ShapeContext,
    ) -> Option<crate::text::ShapedRun> {
        let run =
            crate::text::shape_run_with_shaping_face_context(face, text, 16.0, 0, context).ok()?;
        if run.glyphs.is_empty() || run.glyphs.iter().any(|glyph| glyph.key.glyph == 0) {
            return None;
        }
        Some(run)
    }

    #[cfg(feature = "shaping")]
    fn normalised_glyph_signature(run: &crate::text::ShapedRun) -> Vec<(u32, f32, f32, f32)> {
        let mut pen = 0.0f32;
        run.glyphs
            .iter()
            .map(|glyph| {
                let offset_x = glyph.x - pen;
                pen += glyph.advance;
                (glyph.key.glyph, offset_x, glyph.y, glyph.advance)
            })
            .collect()
    }

    /// 去掉零推进、零偏移且零纵向位移的不可见字形。
    ///
    /// 部分字体会为 variation selector / ZWJ 等默认 ignorable 字符提供
    /// cmap 字形，HarfBuzz 因而可能在 base 字形旁保留一个不可见零宽字形。
    /// 这类附加字形不构成“序列被字体真实替换”的证据；对 joined 与
    /// independent 两侧做相同过滤后，只有真正改变可见字形或定位的序列才算支持。
    #[cfg(feature = "shaping")]
    fn without_invisible_glyphs(signature: Vec<(u32, f32, f32, f32)>) -> Vec<(u32, f32, f32, f32)> {
        signature
            .into_iter()
            .filter(|(_, offset_x, y, advance)| *offset_x != 0.0 || *y != 0.0 || *advance != 0.0)
            .collect()
    }

    #[cfg(feature = "shaping")]
    fn glyph_signatures_match(
        left: &[(u32, f32, f32, f32)],
        right: &[(u32, f32, f32, f32)],
    ) -> bool {
        const EPSILON: f32 = 0.01;
        left.len() == right.len()
            && left.iter().zip(right).all(|(left, right)| {
                left.0 == right.0
                    && (left.1 - right.1).abs() <= EPSILON
                    && (left.2 - right.2).abs() <= EPSILON
                    && (left.3 - right.3).abs() <= EPSILON
            })
    }

    #[cfg(feature = "shaping")]
    fn independent_probe_signature(
        face: &ShapingFace<'_>,
        chars: &[char],
        context: crate::text::ShapeContext,
    ) -> Option<Vec<(u32, f32, f32, f32)>> {
        let mut signature = Vec::new();
        for &ch in chars {
            if !Self::coverage_requires_glyph(ch) {
                continue;
            }
            let mut buf = [0u8; 4];
            let singleton = ch.encode_utf8(&mut buf);
            let run = Self::shape_sequence_probe(face, singleton, context)?;
            signature.extend(Self::normalised_glyph_signature(&run));
        }
        if context.rtl {
            signature.reverse();
        }
        Some(signature)
    }

    #[cfg(feature = "shaping")]
    fn probe_context_changes(
        face: &ShapingFace<'_>,
        text: &str,
        chars: &[char],
        context: crate::text::ShapeContext,
    ) -> Option<bool> {
        let run = Self::shape_sequence_probe(face, text, context)?;
        let joined = Self::normalised_glyph_signature(&run);
        let independent = Self::independent_probe_signature(face, chars, context)?;
        Some(!Self::glyph_signatures_match(&joined, &independent))
    }

    #[cfg(feature = "shaping")]
    fn emoji_sequence_changes_output(
        face: &ShapingFace<'_>,
        cluster: &str,
        run: &crate::text::ShapedRun,
        context: crate::text::ShapeContext,
    ) -> bool {
        // Sequence support is more than "every scalar maps to a non-zero
        // glyph": a font without ZWJ/flag/skin-tone/keycap substitutions
        // still emits independent glyphs (HarfBuzz drops default-ignorable
        // ZWJ).  Compare the joined sequence against shaping its scalars
        // independently; only a real substitution path changes that output.
        let mut independent = Vec::new();
        for ch in cluster
            .chars()
            .filter(|ch| Self::coverage_requires_glyph(*ch))
        {
            let mut buf = [0u8; 4];
            let singleton = ch.encode_utf8(&mut buf);
            let Some(single) = Self::shape_sequence_probe(face, singleton, context) else {
                return false;
            };
            independent.extend(
                Self::without_invisible_glyphs(Self::normalised_glyph_signature(&single))
                    .into_iter()
                    .map(|glyph| glyph.0),
            );
        }
        Self::without_invisible_glyphs(Self::normalised_glyph_signature(run))
            .into_iter()
            .map(|glyph| glyph.0)
            .ne(independent)
    }

    #[cfg(feature = "shaping")]
    fn sequence_script_layout_supported(&self, slot: &FaceSlot, script: Script) -> bool {
        let key = (slot.id().clone(), script);
        if let Some(supported) = self.lock_script_layout_cache().get(&key).copied() {
            return supported;
        }
        let supported = face_layout_supports_script(slot, script);
        let mut cache = self.lock_script_layout_cache();
        if cache.len() >= SCRIPT_LAYOUT_CACHE_CAPACITY {
            cache.clear();
        }
        cache.insert(key, supported);
        supported
    }

    #[cfg(not(feature = "shaping"))]
    fn probe_sequence_support(
        &self,
        _slot: &FaceSlot,
        _cluster: &str,
        _language: Option<&FontLanguage>,
    ) -> bool {
        true
    }

    /// 回退链长度（不含主字体）。
    pub fn fallback_count(&self) -> usize {
        self.faces.len() - 1
    }

    /// 追加一个已验证的共享 face（下标 = fallback slot + 1）。
    ///
    /// 新 face 必须属于同一 `FontContextIdentity`。失败时链保持不变。
    #[doc(hidden)]
    pub fn push_face_slot(&mut self, slot: Arc<FaceSlot>) -> Result<(), FaceSlotError> {
        if slot.id().context() != self.font_context_identity() {
            return Err(FaceSlotError::ContextMismatch);
        }
        if self.faces.len() > usize::from(u16::MAX) {
            return Err(FaceSlotError::FaceChainExhausted);
        }
        self.faces.push(slot);
        self.invalidate_faces();
        Ok(())
    }

    fn invalidate_faces(&mut self) {
        // 新面可能覆盖旧缺字：清掉记忆表，让查询重新判定。
        self.key_cache.clear();
        for slot in &self.advance_cache {
            slot.store(0, Ordering::Relaxed);
        }
        self.lock_fallback_plans().clear();
        self.lock_sequence_cache().clear();
        #[cfg(feature = "shaping")]
        self.lock_script_layout_cache().clear();
        // **图集缓存也要整体作废**：字形缓存的键里带 `face`，而"面号未知时退回主字体"
        // 那条路径会把**主字体的位图**存进 `face = N` 的条目里。一旦 N 号面真的注册进来，
        // 同一个键就会永久命中那张错位图（`cache` 没人清）。清空图集最省事也最安全：
        // 少画一帧的字形，换正确的字形来源。
        self.clear_atlas();
    }

    /// 追加一个**回退字体**（face 编号 = 追加顺序 + 1）。
    ///
    /// 兼容入口：每次调用都会从字节构造新的资源快照和 [`FaceSlot`]。
    /// 解析失败的字节会被忽略（返回 `false`），不影响已有链。
    pub fn push_fallback(&mut self, data: Vec<u8>) -> bool {
        let context = self.font_context_identity();
        let Ok(slot) = FaceSlot::from_bytes(context, data, 0, VariationKey::empty()) else {
            return false;
        };
        self.push_face_slot(Arc::new(slot)).is_ok()
    }

    /// 追加单个回退字体中的指定 collection face。
    ///
    /// 单字体只接受 face 0；TTC/OTC 接受 `0..face_count`。解析失败或
    /// face index 越界时链保持不变并返回 `false`。
    #[doc(hidden)]
    pub fn push_fallback_face(&mut self, data: Vec<u8>, face_index: u32) -> bool {
        let context = self.font_context_identity();
        let Ok(slot) = FaceSlot::from_bytes(context, data, face_index, VariationKey::empty())
        else {
            return false;
        };
        self.push_face_slot(Arc::new(slot)).is_ok()
    }

    /// 追加一个回退字体文件的全部 collection face，返回成功注册的 face 数。
    ///
    /// 单字体与 [`Self::push_fallback`] 一样只注册 face 0；TTC/OTC 按顺序
    /// 注册 `0..face_count`。所有 face 共享同一份 [`FontResourceSnapshot`]，
    /// 因此 `ResolvedFaceId` 保留准确资源与 collection face index。
    #[doc(hidden)]
    pub fn push_fallback_collection(&mut self, data: Vec<u8>) -> usize {
        let Ok(resource) = FontResourceSnapshot::from_bytes(data) else {
            return 0;
        };
        let resource = Arc::new(resource);
        let face_count = ttf_parser::fonts_in_collection(resource.data()).unwrap_or(1);
        let context = self.font_context_identity();
        let mut registered = 0usize;
        for face_index in 0..face_count {
            let Ok(slot) = FaceSlot::from_resource(
                context,
                Arc::clone(&resource),
                face_index,
                VariationKey::empty(),
            ) else {
                continue;
            };
            if self.push_face_slot(Arc::new(slot)).is_err() {
                break;
            }
            registered += 1;
        }
        registered
    }

    /// 所有已注册 face 的稳定顺序指纹。
    fn face_set_fingerprint(&self) -> u64 {
        Self::face_set_fingerprint_for(&self.faces)
    }

    fn face_set_fingerprint_for(faces: &[Arc<FaceSlot>]) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        "y901-shaping-face-set-v1".hash(&mut hasher);
        (faces.len() as u64).hash(&mut hasher);
        for slot in faces {
            slot.id().hash(&mut hasher);
        }
        hasher.finish()
    }

    fn request_fingerprint(&self) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        "y901-shaping-request-v3".hash(&mut hasher);
        self.selection.family.hash(&mut hasher);
        self.selection.weight.hash(&mut hasher);
        self.selection.style.hash(&mut hasher);
        self.selection.stretch.hash(&mut hasher);
        self.selection.language.hash(&mut hasher);
        hasher.finish()
    }

    fn request_fingerprint_for(request: &FontSelectionRequest) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        "y901-shaping-request-v4".hash(&mut hasher);
        request.family().hash(&mut hasher);
        request.weight().hash(&mut hasher);
        request.style().hash(&mut hasher);
        request.stretch().hash(&mut hasher);
        request.fallback().hash(&mut hasher);
        request.language().hash(&mut hasher);
        hasher.finish()
    }

    fn variation_fingerprint(&self) -> u64 {
        Self::variation_fingerprint_for(&self.faces)
    }

    fn variation_fingerprint_for(faces: &[Arc<FaceSlot>]) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        "y901-shaping-variation-v1".hash(&mut hasher);
        for slot in faces {
            slot.id().variation().hash(&mut hasher);
        }
        hasher.finish()
    }

    /// 字符 → 缓存/图集键（**沿回退链**解析到第一个有该字形的面；都没有返回 `None`）。
    fn key_of(&mut self, ch: char) -> Option<GlyphKey> {
        if let Some(hit) = self.key_cache.get(&ch) {
            return *hit;
        }
        let key = self.face_for(ch).and_then(|face| {
            self.gid_of_in(face, ch)
                .map(|gid| GlyphKey::new(face, u32::from(gid)))
        });
        if self.key_cache.len() >= KEY_CACHE_CAPACITY {
            self.key_cache.clear();
        }
        self.key_cache.insert(ch, key);
        key
    }

    /// 只读版：拿字符的缓存键（`&self`，用于 `glyph_at_scale` 等只读路径）。
    ///
    /// 与 [`Self::key_of`] 的区别：只读不写；未命中时现场解析但不回填，
    /// 换取 `&self` 可用性。已由 `key_of` 回填的键（含缺字）仍会命中。
    fn cache_key_of(&self, ch: char) -> Option<GlyphKey> {
        if let Some(hit) = self.key_cache.get(&ch) {
            return *hit;
        }
        let face = self.face_for(ch)?;
        let gid = self.gid_of_in(face, ch)?;
        Some(GlyphKey::new(face, u32::from(gid)))
    }

    /// 缓存键使用的像素字号量化值。
    ///
    /// **键与光栅化必须用同一个值**：旧实现键取 `round()`、`glyph_phased`
    /// 却用未取整的 `self.size` 光栅化，于是 15.6px 与 16.0px 共用键 `16`
    /// 却产生两张不同位图 —— 先插入者胜出，画面随调用顺序变化。
    fn px_key(&self) -> u32 {
        quantize_px(self.size)
    }

    /// 取字形（不命中则现场光栅化并入图集）。
    pub fn glyph(&mut self, ch: char) -> Option<&GlyphInfo> {
        if ch == '\u{00AD}' {
            return Some(&self.blank);
        }
        self.glyph_phased(ch, 0)
    }

    /// **按字号取字形**（per-text 字号）。
    ///
    /// 输入：`ch`、`px`（逻辑像素，取整）。
    /// 返回：该字号下的字形；不命中则**按该字号现场光栅化**。
    ///
    /// **默认路径（`px` 等于引擎基准字号）直接委托 `glyph()`** ——
    /// 保证与加该能力前**逐像素一致**（同一份缓存、同一条光栅化路径）。
    ///
    /// **字号来源必须与 `cell_metrics_for(px)` 同源**（因为宽度度量用的是同一个 px）。
    pub fn glyph_at_size(&mut self, ch: char, px: f32) -> Option<&GlyphInfo> {
        if ch == '\u{00AD}' {
            return Some(&self.blank);
        }
        let k = if px.is_finite() && px > 0.0 {
            quantize_px(px)
        } else {
            self.px_key()
        };
        if k == self.px_key() {
            return self.glyph(ch);
        }
        let gk = self.key_of(ch)?;
        let key = self.glyph_cache_key_for_glyph_key(gk, 0, k)?;
        let frame = self.frame;
        if self.cache.contains_key(&key) {
            let glyph = self.cache.get_mut(&key).expect("contains_key 刚命中");
            glyph.last_used = frame;
            return Some(glyph);
        }
        // 按目标字号光栅化；**不生成 mip**（mip 按基准字号算的级尺寸不适用）。
        let bitmap = self.rasterize_face_gid(&key.face, key.glyph, k as f32, 0)?;
        let info = self.insert_into_atlas(&bitmap, k as f32)?;
        self.cache.insert(key.clone(), info);
        self.cache.get(&key)
    }

    /// 带亚像素相位取字形（`phase` ∈ 0..=3）。
    ///
    /// 缓存 key 是 `(GlyphKey, phase, px)`——同一字的 4 个相位是 4 张不同位图。
    /// **键里的 glyph 来自 cmap 解析**（带记忆表），因此与 [`Self::glyph_keyed`]
    /// 走 shaping 时命中同一条缓存：同一个字形不会被光栅化两次。
    pub fn glyph_phased(&mut self, ch: char, phase: u8) -> Option<&GlyphInfo> {
        if ch == '\u{00AD}' {
            return Some(&self.blank);
        }
        let gk = self.key_of(ch)?;
        let key = self.glyph_cache_key_for_glyph_key(gk, phase, self.px_key())?;
        let frame = self.frame;
        if self.cache.contains_key(&key) {
            let glyph = self.cache.get_mut(&key).expect("contains_key 刚命中");
            glyph.last_used = frame;
            return Some(glyph);
        }
        // 与键同源：键是 `px_key()`，位图也必须按该量化字号光栅化。
        let px = self.px_key() as f32;
        let bitmap = self.rasterize_face_gid(&key.face, key.glyph, px, phase)?;
        let info = self.insert_into_atlas(&bitmap, px)?;
        self.cache.insert(key.clone(), info);
        self.cache.get(&key)
    }

    /// **按字形键取字形**（shaping 路径）。
    ///
    /// 与 [`Self::glyph_phased`] 的区别：`key.glyph` 直接当作 glyph id 光栅化，
    /// **不经 cmap**。连字（`fi` → 单字形）和阿拉伯连写形只有这样才画得对——
    /// 拿字符再查一次 cmap 会退回"每字符一个字形"。
    ///
    /// `key.face` 目前只有 0（单字体）；将来的回退链会用到它，键里已经带了。
    pub fn glyph_keyed(&mut self, key: GlyphKey, phase: u8) -> Option<&GlyphInfo> {
        self.glyph_keyed_at(key, phase, self.size)
    }

    /// 同 [`Self::glyph_keyed`]，但**显式指定像素字号**。
    ///
    /// 为什么需要：shaping 路径按 `px_final = 字号 × DPI × 缩放` 算推进与偏移，
    /// 若位图仍按引擎基准字号取，字会"按 30px 排版、用 15px 的图"——
    /// 字符间距翻倍、字形只有一半大（而 cell 路径一直是对的）。
    pub fn glyph_keyed_at(&mut self, key: GlyphKey, phase: u8, px: f32) -> Option<&GlyphInfo> {
        let face = Arc::clone(self.face_slot(key.face)?);
        self.glyph_keyed_in_face(&face, key.glyph, phase, px)
    }

    /// 按调用级请求取 shaped 字形：`key.face` 是请求候选链内的 fallback 槽下标。
    ///
    /// 缓存键仍使用完整 [`ResolvedFaceId`]，所以不同请求链里相同槽号指向不同
    /// 资源时不会互相命中，也不会因为同一资源在不同链中的位置不同而重复光栅化。
    #[doc(hidden)]
    pub fn glyph_keyed_at_styled(
        &mut self,
        request: &FontSelectionRequest,
        key: GlyphKey,
        phase: u8,
        px: f32,
    ) -> Option<&GlyphInfo> {
        let chain = self.resolved_face_chain(request)?;
        let face = Arc::clone(chain.get(key.face as usize)?);
        self.glyph_keyed_in_face(&face, key.glyph, phase, px)
    }

    fn glyph_keyed_in_face(
        &mut self,
        face: &Arc<FaceSlot>,
        glyph: u32,
        phase: u8,
        px: f32,
    ) -> Option<&GlyphInfo> {
        let px = px.max(1.0);
        let px = quantize_px(px) as f32;
        let cache_key = self.cache_key_for(face, glyph, phase, px as u32);
        let frame = self.frame;
        if self.cache.contains_key(&cache_key) {
            let glyph = self.cache.get_mut(&cache_key).expect("contains_key 刚命中");
            glyph.last_used = frame;
            return Some(glyph);
        }
        let bitmap = crate::font_engine::rasterize_gid_phased_in_face_variation(
            face.data(),
            face.face_index(),
            // 越界 glyph id 返回 `None`（走调用方的"缺字形"处理），
            // **不能**退化成 0：那会把 `.notdef` 方框按错误键缓存一辈子。
            u16::try_from(glyph).ok()?,
            px,
            phase,
            face.id().variation(),
        )?;
        let info = self.insert_into_atlas(&bitmap, px)?;
        self.cache.insert(cache_key.clone(), info);
        self.cache.get(&cache_key)
    }

    /// 把一张覆盖度位图写进图集，返回字形信息。
    fn insert_into_atlas(&mut self, bmp: &GlyphBitmap, px: f32) -> Option<GlyphInfo> {
        if self.cache.len() >= GLYPH_CACHE_MAX_ENTRIES && !self.evict_one() {
            return None;
        }
        let (w, h) = (bmp.width.max(1), bmp.height.max(1));
        let mut pos = self.packer.insert(w + PADDING, h + PADDING);
        if pos.is_none() {
            // `SkylinePacker` 的空洞不会因为"删掉字形"而消失。先压缩一次回收碎片；
            // 在驱逐前压缩，避免旧实现先盲驱 64 个字形、再做一次压缩的抖动。
            let _ = self.compact_atlas();
            pos = self.packer.insert(w + PADDING, h + PADDING);
        }
        if pos.is_none() {
            // 压缩后仍装不下 ⇒ 存活字形的总面积已经超过容量。按小批驱逐最冷字形，
            // 每批后压缩一次，让被驱逐区域真正可复用；64 仍是单次插入的硬上界。
            const EVICT_BATCH: usize = 8;
            let mut attempts = 0;
            while pos.is_none() && attempts < 64 {
                let mut evicted = 0;
                while evicted < EVICT_BATCH && attempts < 64 && self.evict_one() {
                    evicted += 1;
                    attempts += 1;
                }
                if evicted == 0 {
                    break; // 驱不动了
                }
                let _ = self.compact_atlas();
                pos = self.packer.insert(w + PADDING, h + PADDING);
            }
        }
        let (ax, ay) = pos?;

        // 写像素：RGB = 覆盖度，A = 255（与 DirectWrite 路径格式一致）
        let asz = self.atlas_size as usize;
        for y in 0..h as usize {
            for x in 0..w as usize {
                let cov = bmp.coverage.get(y * w as usize + x).copied().unwrap_or(0);
                let i = ((ay as usize + y) * asz + (ax as usize + x)) * 4;
                self.atlas[i] = cov;
                self.atlas[i + 1] = cov;
                self.atlas[i + 2] = cov;
                self.atlas[i + 3] = 255;
            }
        }
        self.dirty.push(DirtyRect {
            x: ax,
            y: ay,
            width: w,
            height: h,
        });
        Some(GlyphInfo {
            width: w,
            height: h,
            bearing_x: bmp.bearing_x,
            bearing_y: bmp.bearing_y,
            advance: bmp.advance,
            atlas_x: ax,
            atlas_y: ay,
            last_used: self.frame,
            // 墨迹密度（分母 = 字身框）在这里算一次，渲染期直接读
            ink: (bmp.coverage.iter().filter(|c| **c > 0).count() as f32 / (px * px).max(1.0))
                .min(1.0),
            // mip 链在 `insert_mips` 里填充；这里先置空
            mips: [None, None, None],
        })
    }

    /// 把一张覆盖率位图写入图集（RGB = 覆盖率，A = 255）并标脏。
    fn blit_into_atlas(&mut self, bmp: &GlyphBitmap, ax: u32, ay: u32) {
        let (w, h) = (bmp.width.max(1), bmp.height.max(1));
        let asz = self.atlas_size as usize;
        for y in 0..h as usize {
            for x in 0..w as usize {
                let cov = bmp.coverage.get(y * w as usize + x).copied().unwrap_or(0);
                let i = ((ay as usize + y) * asz + (ax as usize + x)) * 4;
                self.atlas[i] = cov;
                self.atlas[i + 1] = cov;
                self.atlas[i + 2] = cov;
                self.atlas[i + 3] = 255;
            }
        }
        self.dirty.push(DirtyRect {
            x: ax,
            y: ay,
            width: w,
            height: h,
        });
    }

    /// 为一个字形生成 L1（1/2）与 L2（1/4）并写入图集。
    ///
    /// 为什么每级**重新光栅化**而不是从 L0 降采样：实测结论（见
    /// `docs/design/text-scaling.md` §4.5）—— 4×4 超采样作为无偏真值时，
    /// 重光栅化的 MAD 为 0.0194，盒式滤波为 0.1404（**5× 更近**）。
    ///
    /// 只用 phase 0：缩小后亚像素差异不可见，存 4 个相位只是浪费图集。
    /// 生成 mip 直到 `max_level`（0 = 仅 L1，1 = L1+L2）。
    fn insert_mips_upto(
        &mut self,
        face: &ResolvedFaceId,
        glyph: u32,
        info: &mut GlyphInfo,
        max_level: usize,
    ) {
        let Ok(gid) = u16::try_from(glyph) else {
            return;
        };
        let Some(slot) = self.face_for_resolved_id(face).cloned() else {
            return;
        };
        for level in 0..=max_level.min(1) {
            // 占用率保护：图集接近满时**不生成 L2**（它只服务 s < 0.5 的极端场景）。
            // 为一个很少用到的精度级去挤掉一个真正在用的字形不划算。
            if info.mips.get(level).copied().flatten().is_some() {
                continue; // 该级已有，不重复生成
            }
            if level == 1 && self.packer.stats().occupancy > 0.8 {
                break;
            }
            let size = self.size / (2.0f32.powi(level as i32 + 1));
            if size < 1.0 {
                break;
            }
            let Some(bmp) = crate::font_engine::rasterize_gid_phased_in_face_variation(
                slot.data(),
                slot.face_index(),
                gid,
                size,
                0,
                slot.id().variation(),
            ) else {
                continue;
            };
            let (w, h) = (bmp.width.max(1), bmp.height.max(1));
            let Some((ax, ay)) = self.packer.insert(w + PADDING, h + PADDING) else {
                // 图集满了：**不驱逐**—— mip 是"有更好，没也能用"的东西，
                // 为它赶走真正需要的字形是不划算的。退回 L0 即可。
                break;
            };
            self.blit_into_atlas(&bmp, ax, ay);
            info.mips[level] = Some(crate::font::MipSlot {
                atlas_x: ax,
                atlas_y: ay,
                width: w,
                height: h,
                bearing_x: bmp.bearing_x as f32,
                bearing_y: bmp.bearing_y as f32,
            });
        }
    }

    /// 按**缩放比**选字形与 mip 级。
    ///
    /// 输入：`ch`、`scale`（变换栈的缩放乘积）。
    /// 输出：`MipSelection`；`level` 是**实际用到的**级（不是理论上想用的）。
    /// 副作用：首次对某个字形变小会生成 mip（约 14µs）并产生脏区；后续调用幂等。
    ///
    /// 为什么要把 level **一起返回**而不让渲染器自己算：
    /// 占用率保护可能跳过 L2，此时实际用的是 L1；渲染器若自己重算，
    /// 就会以为"选了 L2"而去读一个不存在的图集坐标。
    pub fn glyph_at_scale(&mut self, ch: char, scale: f32) -> Option<MipSelection<'_>> {
        // 不缩放 / 非法值 / 放大：直接 L0，不生成 mip
        if !(scale.is_finite() && scale > 0.0 && scale < 1.0) {
            self.glyph(ch)?;
            let gk = self.cache_key_of(ch)?;
            let key = self.glyph_cache_key_for_glyph_key(gk, 0, self.px_key())?;
            let g = self.cache.get(&key)?;
            return Some(MipSelection {
                level: 0,
                glyph: g,
                slot: MipSlot {
                    atlas_x: g.atlas_x,
                    atlas_y: g.atlas_y,
                    width: g.width,
                    height: g.height,
                    bearing_x: g.bearing_x as f32,
                    bearing_y: g.bearing_y as f32,
                },
            });
        }

        // 先取 L0（它是 mip 的源，也提供缓存的 ink）
        self.glyph(ch)?;
        let wanted = {
            let gk = self.cache_key_of(ch)?;
            let key = self.glyph_cache_key_for_glyph_key(gk, 0, self.px_key())?;
            let g = self.cache.get(&key)?;
            crate::mip::level_for(scale, g.ink, 2)
        };
        // level 0 就是 L0：**不要生成 mip**。否则 0.75 这类"基础级为 0"的调用
        // 会白白付 14µs 并产生脏区，而画面与不生成时完全一致。
        if wanted == 0 {
            let gk = self.cache_key_of(ch)?;
            let key = self.glyph_cache_key_for_glyph_key(gk, 0, self.px_key())?;
            let g = self.cache.get(&key)?;
            return Some(MipSelection {
                level: 0,
                glyph: g,
                slot: MipSlot {
                    atlas_x: g.atlas_x,
                    atlas_y: g.atlas_y,
                    width: g.width,
                    height: g.height,
                    bearing_x: g.bearing_x as f32,
                    bearing_y: g.bearing_y as f32,
                },
            });
        }
        let _ = self.ensure_mips_upto(ch, wanted.saturating_sub(1));

        let gk = self.cache_key_of(ch)?;
        let key = self.glyph_cache_key_for_glyph_key(gk, 0, self.px_key())?;
        let g = self.cache.get(&key)?;
        // 回退：从 wanted 往下找第一个真正存在的级
        for level in (1..=wanted).rev() {
            if let Some(slot) = g.mip_at(level) {
                return Some(MipSelection {
                    level,
                    glyph: g,
                    slot,
                });
            }
        }
        Some(MipSelection {
            level: 0,
            glyph: g,
            slot: MipSlot {
                atlas_x: g.atlas_x,
                atlas_y: g.atlas_y,
                width: g.width,
                height: g.height,
                bearing_x: g.bearing_x as f32,
                bearing_y: g.bearing_y as f32,
            },
        })
    }

    /// 字形 L0 的**墨迹密度**（墨迹像素 / 字身框面积）。
    ///
    /// 现在是 **O(1)**：值在字形构造时算好并存在 [`GlyphInfo::ink`] 里。
    /// 之前每次调用都遍历整块位图，而渲染每帧都要用它。
    pub fn glyph_ink_ratio(&mut self, ch: char) -> f32 {
        self.glyph(ch).map(|g| g.ink).unwrap_or(0.0)
    }

    /// 按需为已缓存的字形生成 mip 链（幂等：已生成则直接返回）。
    ///
    /// 为什么是**懒生成**而不是安装时生成：
    /// mip 使单字形图集占用从 1× 变成 ~1.6×，直接把
    /// "2048² 装得下 1200 个 CJK × 4 相位"的容量承诺破掉（实测：测试直接取不到字形）。
    /// 而 mip 只在**真的缩小渲染**时才有用，所以把成本推到首次需要它的时候。
    pub fn ensure_mips(&mut self, ch: char) -> bool {
        self.ensure_mips_upto(ch, 2)
    }

    /// 按需生成 mip，**最多到 `max_level` 级**（幂等）。
    ///
    /// 为什么要"有限级"而不只是全部：
    /// L1 的像素面积是 L2 的 4 倍。冷启动时只有 `s ∈ [0.5, 1)`
    /// 需要 L1，把 L2 也一并生成是白付 20% 的时间。
    /// 将来若冷启动超预算，可以改成"首次需要 L2 时才生成 L2"。
    pub fn ensure_mips_upto(&mut self, ch: char, max_level: usize) -> bool {
        let Some(gk) = self.key_of(ch) else {
            return false;
        };
        let Some(key) = self.glyph_cache_key_for_glyph_key(gk, 0, self.px_key()) else {
            return false;
        };
        let Some(info) = self.cache.get(&key) else {
            return false;
        };
        let wanted = max_level.min(2);
        if (0..=wanted).all(|i| info.mips.get(i).copied().flatten().is_some()) {
            return true;
        }
        let mut info = info.clone();
        let Some(face) = self.face_slot(gk.face) else {
            return false;
        };
        let face_id = face.id().clone();
        self.insert_mips_upto(&face_id, gk.glyph, &mut info, wanted);
        info.last_used = self.frame;
        self.cache.insert(key, info);
        true
    }

    /// **重新打包图集**：把仍缓存着的字形搬进一张紧凑的新图集。
    ///
    /// 为什么必须有：`SkylinePacker` 不回收空洞。驱逐只是把像素清零、
    /// 把条目从缓存里删掉，**打包器的 skyline 一点没动** ——
    /// 于是"删了字形却还是插不进新字形"，重试 64 次全部失败，
    /// 最后 `insert_into_atlas` 返回 `None`：文本静默消失。
    ///
    /// 当前帧已返回过的字形（`last_used == self.frame`）可能已经被调用方把 atlas
    /// 坐标固化进本帧实例；压缩必须让它们留在原位。做法：先在全新打包器中按原坐标
    /// `reserve` 当前帧的 L0/mip 槽，再把其余未固定字形按"最近使用优先、组内大块
    /// 优先"重放。固定槽无法预留时整次压缩放弃，绝不破坏仍被引用的坐标。
    ///
    /// 代价：一次 `O(图集大小)` 的内存与拷贝 + 一次整张上传，只在插入失败时发生。
    /// 未固定字形的 mip 槽在移动后坐标失效，这里直接丢弃 —— 渲染侧会回落到 L0，
    /// 正确性不受影响，需要时 `ensure_mips` 会重建。
    fn compact_atlas(&mut self) -> bool {
        #[derive(Clone, Copy)]
        struct CopyRect {
            x: u32,
            y: u32,
            w: u32,
            h: u32,
        }

        fn copy_rect(
            src: &[u8],
            dst: &mut [u8],
            size: u32,
            src_rect: CopyRect,
            dst_rect: CopyRect,
        ) -> bool {
            let Some(stride) = usize::try_from(size)
                .ok()
                .and_then(|value| value.checked_mul(4))
            else {
                return false;
            };
            if src_rect.w != dst_rect.w || src_rect.h != dst_rect.h {
                return false;
            }
            let Some(row_bytes) = usize::try_from(src_rect.w)
                .ok()
                .and_then(|value| value.checked_mul(4))
            else {
                return false;
            };
            let Ok(src_x) = usize::try_from(src_rect.x) else {
                return false;
            };
            let Ok(src_y) = usize::try_from(src_rect.y) else {
                return false;
            };
            let Ok(dst_x) = usize::try_from(dst_rect.x) else {
                return false;
            };
            let Ok(dst_y) = usize::try_from(dst_rect.y) else {
                return false;
            };
            let height = src_rect.h as usize;
            for row in 0..height {
                let Some(src_start) = src_y
                    .checked_add(row)
                    .and_then(|y| y.checked_mul(stride))
                    .and_then(|offset| offset.checked_add(src_x.checked_mul(4)?))
                else {
                    return false;
                };
                let Some(dst_start) = dst_y
                    .checked_add(row)
                    .and_then(|y| y.checked_mul(stride))
                    .and_then(|offset| offset.checked_add(dst_x.checked_mul(4)?))
                else {
                    return false;
                };
                let (Some(src_end), Some(dst_end)) = (
                    src_start.checked_add(row_bytes),
                    dst_start.checked_add(row_bytes),
                ) else {
                    return false;
                };
                let (Some(src_slice), Some(dst_slice)) =
                    (src.get(src_start..src_end), dst.get_mut(dst_start..dst_end))
                else {
                    return false;
                };
                dst_slice.copy_from_slice(src_slice);
            }
            true
        }

        let mut pinned: Vec<GlyphCacheKey> = self
            .cache
            .iter()
            .filter(|(_, glyph)| glyph.last_used == self.frame)
            .map(|(key, _)| key.clone())
            .collect();
        pinned.sort_by_key(|key| {
            let glyph = &self.cache[key];
            (
                glyph.atlas_y,
                glyph.atlas_x,
                key.face.resource().get(),
                key.face.face_index(),
                key.glyph,
                key.phase,
                key.px,
            )
        });

        let mut fixed_rects: Vec<(u32, u32, u32, u32)> = Vec::new();
        for key in &pinned {
            let Some(glyph) = self.cache.get(key) else {
                continue;
            };
            fixed_rects.push((
                glyph.atlas_x,
                glyph.atlas_y,
                glyph.width + PADDING,
                glyph.height + PADDING,
            ));
            for slot in glyph.mips.iter().flatten() {
                fixed_rects.push((
                    slot.atlas_x,
                    slot.atlas_y,
                    slot.width + PADDING,
                    slot.height + PADDING,
                ));
            }
        }
        fixed_rects.sort_by_key(|(x, y, _, _)| (*y, *x));

        let mut packer = SkylinePacker::new(self.atlas_size);
        for (x, y, w, h) in fixed_rects {
            if !packer.reserve(x, y, w, h) {
                return false;
            }
        }

        let mut atlas = vec![0u8; self.atlas.len()];
        for key in &pinned {
            let Some(glyph) = self.cache.get(key) else {
                continue;
            };
            if !copy_rect(
                &self.atlas,
                &mut atlas,
                self.atlas_size,
                CopyRect {
                    x: glyph.atlas_x,
                    y: glyph.atlas_y,
                    w: glyph.width,
                    h: glyph.height,
                },
                CopyRect {
                    x: glyph.atlas_x,
                    y: glyph.atlas_y,
                    w: glyph.width,
                    h: glyph.height,
                },
            ) {
                return false;
            }
            for slot in glyph.mips.iter().flatten() {
                if !copy_rect(
                    &self.atlas,
                    &mut atlas,
                    self.atlas_size,
                    CopyRect {
                        x: slot.atlas_x,
                        y: slot.atlas_y,
                        w: slot.width,
                        h: slot.height,
                    },
                    CopyRect {
                        x: slot.atlas_x,
                        y: slot.atlas_y,
                        w: slot.width,
                        h: slot.height,
                    },
                ) {
                    return false;
                }
            }
        }

        let mut rebuilt: HashMap<GlyphCacheKey, GlyphInfo> =
            HashMap::with_capacity(self.cache.len());
        for key in &pinned {
            if let Some(glyph) = self.cache.get(key) {
                rebuilt.insert(key.clone(), glyph.clone());
            }
        }

        let mut order: Vec<GlyphCacheKey> = self
            .cache
            .iter()
            .filter(|(_, glyph)| glyph.last_used != self.frame)
            .map(|(key, _)| key.clone())
            .collect();
        // **最近使用优先，再大块优先**：压缩过程中若总形状仍装不下，会丢弃排在
        // 后面的条目。只按面积排序会把小号但正在显示的字形丢在冷字形之后；
        // 按最近使用分组后，最近显示的未固定集先获得空间，组内再按面积降碎片。
        order.sort_by_key(|k| {
            let g = &self.cache[k];
            (
                std::cmp::Reverse(g.last_used),
                std::cmp::Reverse((g.width as u64) * (g.height as u64)),
                k.face.resource().get(),
                k.face.face_index(),
                k.glyph,
                k.phase,
                k.px,
            )
        });
        for key in order {
            let Some(old) = self.cache.get(&key).cloned() else {
                continue;
            };
            let Some((nx, ny)) = packer.insert(old.width + PADDING, old.height + PADDING) else {
                continue;
            };
            if !copy_rect(
                &self.atlas,
                &mut atlas,
                self.atlas_size,
                CopyRect {
                    x: old.atlas_x,
                    y: old.atlas_y,
                    w: old.width,
                    h: old.height,
                },
                CopyRect {
                    x: nx,
                    y: ny,
                    w: old.width,
                    h: old.height,
                },
            ) {
                continue;
            }
            let mut moved = old;
            moved.atlas_x = nx;
            moved.atlas_y = ny;
            moved.mips = [None, None, None];
            rebuilt.insert(key, moved);
        }

        self.cache = rebuilt;
        self.packer = packer;
        self.atlas = atlas;
        // 整张重建：一次全量上传，比拼几十个互相覆盖的脏区更省事也更安全
        self.dirty.clear();
        self.dirty.push(DirtyRect {
            x: 0,
            y: 0,
            width: self.atlas_size,
            height: self.atlas_size,
        });
        true
    }

    /// 驱逐**一个**最久未用的字形（保留热集）。
    ///
    /// 返回：`false` = 没有可驱逐的候选（全在热集保护期内）。
    fn evict_one(&mut self) -> bool {
        let current = self.frame;
        let cutoff = self.frame.saturating_sub(PIN_LAST as u64);
        // **热集保护不能变成"永不驱逐"**：`frame` 从 0 开始时 `cutoff == 0`，
        // 而 `last_used >= 0` 恒成立，于是前 512 帧里一个都驱不掉 ——
        // 图集一满，字形就永久丢失（会话刚开始、字号动画把图集填满就是这种场景）。
        // 所以先按"冷集"挑，挑不到就退化为"未固定表最冷"，至少能腾出空间。
        // 但当前帧的条目可能已被本帧实例引用，绝不能移动或驱逐。
        let victim = self
            .cache
            .iter()
            .filter(|(_, g)| g.last_used != current && g.last_used < cutoff)
            .min_by_key(|(_, g)| g.last_used)
            .map(|(c, _)| c.clone())
            .or_else(|| {
                self.cache
                    .iter()
                    .filter(|(_, g)| g.last_used != current)
                    .min_by_key(|(_, g)| g.last_used)
                    .map(|(c, _)| c.clone())
            });
        let Some(victim) = victim else {
            return false;
        };
        if let Some(g) = self.cache.remove(&victim) {
            let asz = self.atlas_size as usize;
            for y in g.atlas_y..g.atlas_y + g.height {
                for x in g.atlas_x..g.atlas_x + g.width {
                    let i = ((y as usize) * asz + x as usize) * 4;
                    self.atlas[i..i + 4].fill(0);
                }
            }
            self.dirty.push(DirtyRect {
                x: g.atlas_x,
                y: g.atlas_y,
                width: g.width,
                height: g.height,
            });
            // mip 区域同样要清零并标脏，否则阴影会永久留在图集里
            for slot in g.mips.iter().flatten() {
                for y in slot.atlas_y..slot.atlas_y + slot.height {
                    for x in slot.atlas_x..slot.atlas_x + slot.width {
                        let i = ((y as usize) * asz + x as usize) * 4;
                        self.atlas[i..i + 4].fill(0);
                    }
                }
                self.dirty.push(DirtyRect {
                    x: slot.atlas_x,
                    y: slot.atlas_y,
                    width: slot.width,
                    height: slot.height,
                });
            }
            self.evicted_last_frame += 1;
            return true;
        }
        false
    }

    #[cfg(feature = "shaping")]
    fn variation_selector_mapping_supported(slot: &FaceSlot, cluster: &str) -> bool {
        let Some(face) = super::parse_face(slot.data(), slot.face_index()) else {
            return false;
        };
        let mut previous = None;
        let mut mapped = false;
        for ch in cluster.chars() {
            if Self::is_variation_selector(ch) {
                let Some(base) = previous else {
                    return false;
                };
                match face.glyph_variation_index(base, ch) {
                    Some(glyph) if glyph.0 != 0 => mapped = true,
                    _ => return false,
                }
            }
            previous = Some(ch);
        }
        mapped
    }

    /// 图集占用率（0..1）。
    pub fn occupancy(&self) -> f32 {
        let used: u32 = self
            .cache
            .values()
            .map(|g| (g.width + PADDING) * (g.height + PADDING))
            .sum();
        used as f32 / (self.atlas_size * self.atlas_size) as f32
    }

    /// 上一帧驱逐的字形数（验收指标）。
    pub fn evicted_last_frame(&self) -> usize {
        self.evicted_last_frame
    }

    /// 当前图集帧号（诊断）。
    ///
    /// 每 `begin_frame` 递增；`evict_one` 用它算"最近 512 帧"的 `cutoff`。
    /// 若某个后端从不调用 `begin_frame`，这里会恒为 0，LRU 热集保护随之失效。
    pub fn frame(&self) -> u64 {
        self.frame
    }

    /// 尚未被 [`Self::take_dirty`] 取走的脏区数量（诊断）。
    ///
    /// 软渲染路径不上传图集，但仍必须每帧消费；否则这个值随光栅化过的字形数增长。
    pub fn pending_dirty_len(&self) -> usize {
        self.dirty.len()
    }

    /// 清空图集（验收用：清空后必须能全量恢复）。
    pub fn clear_atlas(&mut self) {
        self.cache.clear();
        // **必须用 `self.atlas_size`**：写死 `ATLAS_SIZE`(2048) 会让 packer 把后续字形
        // 分配到"像素缓冲区之外"（`with_atlas_size` 可以把缓冲调小），
        // 紧接着的写入就是越界 panic 或写进下一行造成花屏。
        self.packer = SkylinePacker::new(self.atlas_size);
        self.atlas.fill(0);
        // 整张图集已清空，逐块脏区不再描述有效增量；由 reset 一次性重建。
        self.dirty.clear();
        self.reset_pending = true;
    }

    /// 释放字体字节、图集与派生缓存（幂等）。
    ///
    /// 仅用于 runtime 终止。释放后保留配置字段，使重复调用与基本查询不会 panic，
    /// 但该引擎不再用于排版或光栅化。
    pub fn release_resources(&mut self) {
        self.faces.clear();
        self.faces.shrink_to_fit();
        self.context_snapshot = None;
        {
            let mut chains = self
                .styled_face_chains
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            chains.clear();
            chains.shrink_to_fit();
        }
        self.cache.clear();
        self.cache.shrink_to_fit();
        self.key_cache.clear();
        self.key_cache.shrink_to_fit();
        for slot in &self.advance_cache {
            slot.store(0, Ordering::Relaxed);
        }
        self.atlas = Vec::new();
        self.atlas_size = 0;
        self.packer = SkylinePacker::new(0);
        self.units_per_em = 0.0;
        self.dirty = Vec::new();
        self.reset_pending = false;
        self.evicted_last_frame = 0;
        {
            let mut plans = self
                .fallback_plans
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            plans.clear();
            plans.shrink_to_fit();
        }
        {
            let mut support = self
                .sequence_support_cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            support.clear();
            support.shrink_to_fit();
        }
        #[cfg(feature = "shaping")]
        {
            let mut scripts = self
                .script_layout_cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            scripts.clear();
            scripts.shrink_to_fit();
        }
    }

    /// 开始一帧（推进帧号，重置驱逐计数）。
    pub fn begin_frame(&mut self) {
        self.frame = self.frame.wrapping_add(1);
        self.evicted_last_frame = 0;
    }

    /// 取走脏区：`reset` 为 true 表示整张图集需重建（消耗式）。
    pub fn take_dirty(&mut self) -> (bool, Vec<DirtyRect>) {
        let reset = std::mem::replace(&mut self.reset_pending, false);
        let dirty = std::mem::take(&mut self.dirty);
        (reset, dirty)
    }

    /// 图集像素（RGBA）。
    pub fn atlas(&self) -> &[u8] {
        &self.atlas
    }

    /// 指定面的字体原始字节。
    pub fn font_data_for(&self, face: u16) -> Option<&[u8]> {
        self.face_data(face)
    }

    /// **字体原始字节**（shaping 需要它重新解析 OpenType 表）。
    pub fn font_data(&self) -> Option<&[u8]> {
        self.faces.first().map(|slot| slot.data().as_ref())
    }

    /// 图集边长。
    pub fn atlas_size(&self) -> u32 {
        self.atlas_size
    }

    /// 基线高度。
    pub fn ascent(&self) -> f32 {
        self.ascent
    }

    /// 格宽度。
    pub fn cell_width(&self) -> f32 {
        self.cell.w
    }

    /// 格高度。
    pub fn cell_height(&self) -> f32 {
        self.cell.h
    }

    /// **仅测试**：把打包器的占用率直接设成某个比例。
    #[cfg(test)]
    pub(crate) fn force_occupancy_for_test(&mut self, ratio: f32) {
        let total = self.packer.size_u64() as f64;
        self.packer
            .set_used_area_for_test((total * ratio as f64) as u64);
    }

    /// 已缓存字形数。
    pub fn glyph_count(&self) -> usize {
        self.cache.len()
    }
}

impl FontEngine for MyFontEngine {
    fn glyph(&mut self, ch: char) -> Option<&GlyphInfo> {
        MyFontEngine::glyph(self, ch)
    }
    /// **真实字宽**（hmtx）：比例字体下 `'i'` 与 `'m'` 宽度不同。
    ///
    /// 只有在字体有该字形时才用真实值，否则回退到格宽；
    /// 不同字号按 `px / units_per_em` 线性换算（与光栅化同一比例）。
    /// 本引擎构造时的字号（与光栅化基准一致）。
    fn size_px(&self) -> f32 {
        self.size
    }

    /// **真实字宽**（hmtx）：比例字体下 `'i'` 与 `'m'` 宽度不同。
    ///
    /// 只有在字体链有该字形时才用真实值，否则回退到格宽；
    /// 不同字号按**命中 face 的** `px / units_per_em` 线性换算。
    fn advance(&self, ch: char, px: f32) -> f32 {
        // SOFT HYPHEN 在非断行点不可见、不推进；断行处的可见 `-` 由排版层补画。
        if ch == '\u{00AD}' {
            return 0.0;
        }
        let px = px.max(1.0);
        // 缓存的是字体单位：同一字符在不同字号下只差一次线性换算。
        // 公式与 `glyph_advance_px` 保持同序，避免亚像素位置发生位级漂移。
        if let Some((units, upem)) = self.advance_metrics_of(ch) {
            if upem > 0.0 {
                let w = units * px / upem;
                if w > 0.0 {
                    return w;
                }
            }
        }
        let cell_w = crate::font::cell_metrics_for(px).0;
        self.cell_span(ch) as f32 * cell_w
    }

    fn cell_span(&self, ch: char) -> u32 {
        MyFontEngine::cell_span(self, ch)
    }

    /// **按字号取字形**（per-text 字号）：必须转发到本引擎的同名方法。
    ///
    /// 不转发会静默采用 trait 的默认实现 `self.glyph(ch)`——那**永远返回基准字号**的
    /// 位图。于是 `TextStyle::size = 12` 的标签按 12px 排版却画 16px 字形
    /// （字挤在一起），`size = 24` 的标题按 24px 排版却画 16px 字形
    /// （一行里字高低大小不一）。这正是“文字发紧、高低不齐”的直接原因之一。
    fn glyph_at_size(&mut self, ch: char, px: f32) -> Option<&GlyphInfo> {
        MyFontEngine::glyph_at_size(self, ch, px)
    }

    fn glyph_at_scale(&mut self, ch: char, scale: f32) -> Option<crate::font::ScaledGlyph> {
        let sel = MyFontEngine::glyph_at_scale(self, ch, scale)?;
        Some(crate::font::ScaledGlyph {
            level: sel.level,
            slot: sel.slot,
            w: sel.glyph.width,
            h: sel.glyph.height,
            advance: sel.glyph.advance,
        })
    }
    fn atlas(&self) -> &[u8] {
        &self.atlas
    }
    fn atlas_size(&self) -> u32 {
        self.atlas_size
    }
    fn take_dirty(&mut self) -> (bool, Vec<DirtyRect>) {
        MyFontEngine::take_dirty(self)
    }
    fn begin_frame(&mut self) {
        MyFontEngine::begin_frame(self)
    }
    fn release_resources(&mut self) {
        MyFontEngine::release_resources(self)
    }
    fn frame(&self) -> u64 {
        MyFontEngine::frame(self)
    }
    fn pending_dirty_len(&self) -> usize {
        MyFontEngine::pending_dirty_len(self)
    }
    fn ascent(&self) -> f32 {
        self.ascent
    }

    fn descent(&self) -> f32 {
        self.descent
    }
    fn cell_width(&self) -> f32 {
        self.cell.w
    }
    fn cell_height(&self) -> f32 {
        self.cell.h
    }

    // ---- shaping / 回退链：**必须逐个转发** ----
    //
    // 这组方法以前只作为**固有方法**存在于 `MyFontEngine` 上，trait 侧没有覆盖 ——
    // 而 `SoftBackend` 持有的是 `Box<dyn FontEngine>`，所以调用落到 trait 的默认实现：
    //   * `font_data()` 默认返回 `None` → `font_data_for(0)` 也返回 `None`
    //     → `draw_text_shaped` 一检测到"没有字体字节"就整体退回 cell 路径。
    //   也就是说 **shaping 路径在多行文本之外从未真正跑过**（阿拉伯/希伯来/组合记号
    //   全部静默走 cell 路径），所有 shaping 相关的修复都成了死代码。
    fn font_data(&self) -> Option<&[u8]> {
        self.faces.first().map(|slot| slot.data().as_ref())
    }

    fn font_data_for(&self, face: u16) -> Option<&[u8]> {
        self.face_data(face)
    }

    fn font_face_index_for(&self, face: u16) -> Option<u32> {
        MyFontEngine::font_face_index_for(self, face)
    }

    fn shaping_face(&self, face: u16) -> Option<ShapingFace<'_>> {
        self.face_slot(face).map(|slot| {
            ShapingFace::with_resolved_face(slot.data(), slot.face_index(), slot.id())
                .with_language(self.selection.language.as_ref().map(FontLanguage::as_str))
        })
    }

    fn rebind_font_context(&mut self, identity: FontContextIdentity) -> Result<(), FaceSlotError> {
        MyFontEngine::rebind_font_context(self, identity)
    }

    fn font_context_identity(&self) -> Option<FontContextIdentity> {
        Some(MyFontEngine::font_context_identity(self))
    }

    fn shaping_identity(&self) -> ShapingIdentity {
        MyFontEngine::shaping_identity(self)
    }

    fn styled_font_selection_supported(&self) -> bool {
        MyFontEngine::styled_font_selection_supported(self)
    }

    fn font_selection_faces(&self, request: &FontSelectionRequest) -> Option<Vec<Arc<FaceSlot>>> {
        MyFontEngine::font_selection_faces(self, request)
    }

    fn shaping_face_styled(
        &self,
        request: &FontSelectionRequest,
        face: u16,
    ) -> Option<ShapingFace<'_>> {
        MyFontEngine::shaping_face_styled(self, request, face)
    }

    fn resolve_cluster_in_text_styled(
        &self,
        request: &FontSelectionRequest,
        text: &str,
        range: std::ops::Range<usize>,
    ) -> Option<ClusterResolution> {
        MyFontEngine::resolve_cluster_in_text_styled(self, request, text, range)
    }

    #[cfg(feature = "shaping")]
    fn resolve_cluster_in_text_with_runs_styled(
        &self,
        request: &FontSelectionRequest,
        text: &str,
        runs: &[crate::text::ShapingRun],
        range: std::ops::Range<usize>,
    ) -> Option<ClusterResolution> {
        MyFontEngine::resolve_cluster_in_text_with_runs_styled(self, request, text, runs, range)
    }

    #[cfg(feature = "shaping")]
    fn resolve_cluster_in_text_directional_styled(
        &self,
        request: &FontSelectionRequest,
        text: &str,
        direction: y901_ui::TextDirection,
        range: std::ops::Range<usize>,
    ) -> Option<ClusterResolution> {
        MyFontEngine::resolve_cluster_in_text_directional_styled(
            self, request, text, direction, range,
        )
    }

    fn glyph_keyed_at_styled(
        &mut self,
        request: &FontSelectionRequest,
        key: crate::text::GlyphKey,
        phase: u8,
        px: f32,
    ) -> Option<&crate::font::GlyphInfo> {
        MyFontEngine::glyph_keyed_at_styled(self, request, key, phase, px)
    }

    fn primary_font_metrics_styled(
        &self,
        request: &FontSelectionRequest,
        size_px: f32,
    ) -> Option<FontMetrics> {
        MyFontEngine::primary_font_metrics_styled(self, request, size_px)
    }

    fn font_metrics_for_face_styled(
        &self,
        request: &FontSelectionRequest,
        face: u16,
        size_px: f32,
    ) -> Option<FontMetrics> {
        MyFontEngine::font_metrics_for_face_styled(self, request, face, size_px)
    }

    fn shaping_identity_styled(&self, request: &FontSelectionRequest) -> ShapingIdentity {
        MyFontEngine::shaping_identity_styled(self, request)
    }

    fn primary_font_metrics(&self, size_px: f32) -> Option<FontMetrics> {
        MyFontEngine::primary_font_metrics(self, size_px)
    }

    fn font_metrics_for_face(&self, face: u16, size_px: f32) -> Option<FontMetrics> {
        MyFontEngine::font_metrics_for_face(self, face, size_px)
    }

    fn face_for(&self, ch: char) -> Option<u16> {
        MyFontEngine::face_for(self, ch)
    }

    fn face_for_cluster(&self, cluster: &str) -> Option<u16> {
        MyFontEngine::face_for_cluster(self, cluster)
    }

    fn resolve_cluster(&self, cluster: &str) -> Option<ClusterResolution> {
        MyFontEngine::resolve_cluster(self, cluster)
    }

    fn resolve_cluster_in_text(
        &self,
        text: &str,
        range: std::ops::Range<usize>,
    ) -> Option<ClusterResolution> {
        MyFontEngine::resolve_cluster_in_text(self, text, range)
    }

    #[cfg(feature = "shaping")]
    fn resolve_cluster_in_text_with_runs(
        &self,
        text: &str,
        runs: &[crate::text::ShapingRun],
        range: std::ops::Range<usize>,
    ) -> Option<ClusterResolution> {
        MyFontEngine::resolve_cluster_in_text_with_runs(self, text, runs, range)
    }

    #[cfg(feature = "shaping")]
    fn resolve_cluster_in_text_directional(
        &self,
        text: &str,
        direction: y901_ui::TextDirection,
        range: std::ops::Range<usize>,
    ) -> Option<ClusterResolution> {
        MyFontEngine::resolve_cluster_in_text_directional(self, text, direction, range)
    }

    fn glyph_coverage(&self, ch: char) -> GlyphCoverage {
        let Some(face) = MyFontEngine::face_for(self, ch) else {
            return GlyphCoverage::Missing;
        };
        let Some(slot) = self.face_slot(face) else {
            return GlyphCoverage::Missing;
        };
        let Some(data) = self.face_data(face) else {
            return GlyphCoverage::Missing;
        };
        crate::font_engine::glyph_coverage_of_in_face(data, slot.face_index(), ch)
    }

    /// **shaped 推进宽度**：与 `draw_text_shaped` 同源（同样切面、同样 shaping、
    /// 同样按 `run.width` 求和），保证"量出来的宽度 == 画出来的宽度"。
    #[cfg(feature = "shaping")]
    fn shaped_width(&self, text: &str, px: f32) -> Option<f32> {
        crate::text::layout::shape_text_by_cluster_with_direction_and_resolution_at(
            text,
            px.max(1.0),
            y901_ui::TextDirection::Auto,
            |range, _cluster| self.resolve_cluster_in_text(text, range),
            |face| self.shaping_face(face),
        )
        .map(|report| report.layout.width)
    }

    fn glyph_keyed(
        &mut self,
        key: crate::text::GlyphKey,
        phase: u8,
    ) -> Option<&crate::font::GlyphInfo> {
        MyFontEngine::glyph_keyed(self, key, phase)
    }

    fn glyph_keyed_at(
        &mut self,
        key: crate::text::GlyphKey,
        phase: u8,
        px: f32,
    ) -> Option<&crate::font::GlyphInfo> {
        MyFontEngine::glyph_keyed_at(self, key, phase, px)
    }
}

#[cfg(test)]
mod glyph_key_tests {
    //! 图集键换成 [`GlyphKey`] 之后的两条硬约束：
    //! 1. cell 路径（按字符）必须与改造前逐像素一致；
    //! 2. shaping 路径（按 glyph id）必须能画出「同一字符的另一个字形」，
    //!    且不与按字符的条目共用缓存槽位。

    use super::*;

    fn engine() -> MyFontEngine {
        let (cw, ch) = crate::cell_metrics_for(16.0);
        MyFontEngine::new(crate::test_fonts::latin(), 16.0, y901_ui::Size::new(cw, ch))
            .expect("engine")
    }

    fn font() -> Vec<u8> {
        crate::test_fonts::latin()
    }

    #[test]
    fn soft_hyphen_has_no_visible_advance_or_ink() {
        let mut engine = engine();
        assert_eq!(
            engine.advance('\u{00AD}', 16.0),
            0.0,
            "soft hyphen 在非断行点必须零推进"
        );
        let glyph = engine.glyph('\u{00AD}').expect("soft hyphen glyph lookup");
        assert_eq!(glyph.advance, 0.0);
        assert_eq!(glyph.ink, 0.0, "soft hyphen 不得产生可见墨迹");
    }

    #[test]
    fn char_path_and_glyph_id_path_produce_identical_bitmaps() {
        let data = font();
        let gid = super::super::glyph_id_of(&data, 'A').expect("A 应有字形");
        let by_char = super::super::rasterize_glyph_phased(&data, 'A', 16.0, 0).expect("char");
        let by_gid = super::super::rasterize_gid_phased(&data, gid, 16.0, 0).expect("gid");
        assert_eq!(by_char.width, by_gid.width);
        assert_eq!(by_char.height, by_gid.height);
        assert_eq!(by_char.bearing_x, by_gid.bearing_x);
        assert_eq!(by_char.bearing_y, by_gid.bearing_y);
        assert_eq!(by_char.coverage, by_gid.coverage, "两条路径必须逐像素一致");
    }

    #[test]
    fn glyph_keyed_rasterizes_by_glyph_id_not_by_cmap() {
        let mut e = engine();
        let data = font();
        let gid_a = super::super::glyph_id_of(&data, 'A').expect("A");
        let expected = e.glyph_phased('A', 0).expect("glyph(A)").clone();
        let got = e
            .glyph_keyed(GlyphKey::new(0, gid_a as u32), 0)
            .expect("keyed");
        assert_eq!((got.width, got.height), (expected.width, expected.height));
        assert_eq!(
            (got.atlas_x, got.atlas_y),
            (expected.atlas_x, expected.atlas_y),
            "同一字形应命中同一槽位（键等价）"
        );
    }

    #[test]
    fn different_glyph_ids_do_not_share_a_slot() {
        let mut e = engine();
        let data = font();
        let a = super::super::glyph_id_of(&data, 'A').expect("A") as u32;
        let b = super::super::glyph_id_of(&data, 'B').expect("B") as u32;
        let pa = {
            let g = e.glyph_keyed(GlyphKey::new(0, a), 0).expect("A");
            (g.atlas_x, g.atlas_y)
        };
        let pb = {
            let g = e.glyph_keyed(GlyphKey::new(0, b), 0).expect("B");
            (g.atlas_x, g.atlas_y)
        };
        assert_ne!(pa, pb, "不同 glyph id 不能共用槽位");
    }

    #[test]
    fn explicit_fixture_fallbacks_prepare_each_face() {
        let mut e = engine();
        assert_eq!(e.fallback_count(), 0);
        assert!(e.push_fallback(crate::test_fonts::cjk()));
        assert!(e.push_fallback(crate::test_fonts::emoji()));
        assert_eq!(e.fallback_count(), 2, "注册顺序必须稳定");
        assert_eq!(e.face_for('中'), Some(1), "CJK 应命中第一个回退面");
        assert_eq!(e.face_for('\u{1F44D}'), Some(2), "emoji 应命中第二个回退面");
    }

    #[test]
    fn face_chain_is_bounded_to_u16_slot_index_space() {
        let mut e = engine();
        assert!(e.push_fallback(crate::test_fonts::cjk()));
        let primary = Arc::clone(&e.faces[0]);
        let cjk = Arc::clone(&e.faces[1]);
        let capacity = usize::from(u16::MAX) + 1;

        e.faces.resize(capacity, Arc::clone(&primary));
        e.faces[1] = Arc::clone(&primary);
        e.faces[usize::from(u16::MAX)] = Arc::clone(&cjk);
        e.invalidate_faces();

        assert_eq!(
            e.face_for('中'),
            Some(u16::MAX),
            "最高槽位 65535 仍须可被选中，不能回绕到低编号面"
        );
        assert_eq!(e.faces.len(), capacity);

        let err = e
            .push_face_slot(Arc::clone(&primary))
            .expect_err("槽位空间已满时必须拒绝追加");
        assert_eq!(err, FaceSlotError::FaceChainExhausted);
        assert_eq!(e.faces.len(), capacity, "拒绝追加时链必须保持不变");
        assert_eq!(e.face_for('中'), Some(u16::MAX));
    }

    #[test]
    fn fixture_cluster_selection_keeps_one_face_per_grapheme() {
        let mut e = engine();
        assert!(e.push_fallback(crate::test_fonts::cjk()));
        assert!(e.push_fallback(crate::test_fonts::emoji()));

        assert_eq!(e.face_for_cluster("e\u{301}"), Some(0));
        assert_eq!(e.face_for_cluster("中"), Some(1));
        assert_eq!(
            e.face_for_cluster("\u{1F44D}\u{1F3FD}"),
            Some(2),
            "肤色修饰符必须与 emoji 基字使用同一回退面"
        );
        assert_eq!(
            e.face_for_cluster("\u{1F1E8}\u{1F1F3}"),
            Some(2),
            "区域指示符序列必须留在同一个 emoji 面"
        );
    }

    #[test]
    fn cluster_resolution_separates_coverage_failure_from_render_face() {
        let mut e = engine();
        assert!(e.push_fallback(crate::test_fonts::cjk()));
        assert!(e.push_fallback(crate::test_fonts::emoji()));
        let primary_id = e.face_slot(0).expect("primary").id().clone();
        let cjk_id = e.face_slot(1).expect("CJK").id().clone();
        let emoji_id = e.face_slot(2).expect("emoji").id().clone();

        let partial = e.resolve_cluster("中\u{301}").expect("cluster resolution");
        assert_eq!(partial.primary_face(), &primary_id);
        assert_eq!(partial.render_slot(), 1, "缺字渲染面应覆盖基字");
        assert_eq!(partial.render_face(), &cjk_id);
        assert_eq!(partial.candidate_faces().len(), 2);
        assert!(partial.missing_anywhere().is_empty());
        match partial.coverage() {
            ClusterCoverage::PartiallyCovered { face, missing } => {
                assert_eq!(face, &cjk_id);
                assert_eq!(missing, &vec!['\u{301}']);
            }
            other => panic!("应明确报告部分覆盖，实得 {other:?}"),
        }
        assert_eq!(
            e.face_for_cluster("中\u{301}"),
            None,
            "没有完整覆盖时旧查询接口不得静默返回基字所在 face"
        );

        let missing = e
            .resolve_cluster("\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}")
            .expect("cluster resolution");
        assert_eq!(missing.render_slot(), 0, "无基字覆盖时回退主面");
        assert_eq!(missing.render_face(), &primary_id);
        assert_eq!(missing.missing_anywhere().len(), 3);
        assert!(matches!(
            missing.coverage(),
            ClusterCoverage::Missing { missing } if missing.len() == 3
        ));

        let full = e
            .resolve_cluster("\u{1F44D}\u{1F3FD}")
            .expect("cluster resolution");
        assert_eq!(full.render_slot(), 2);
        assert_eq!(full.render_face(), &emoji_id);
        assert!(matches!(
            full.coverage(),
            ClusterCoverage::FullyCovered { face } if face == &emoji_id
        ));
    }

    /// `key_cache` 不能把"当前没有该字形"记成永久结论：
    /// 后加的回退面可能补上缺字，`push_fallback` 必须让缓存重新判定。
    #[test]
    fn fallback_registration_invalidates_cached_missing_keys() {
        let mut e = engine();
        // DejaVu Sans 没有 CJK；先查一次，让 `key_cache` 记住 None。
        assert!(e.glyph('父').is_none(), "前置：测试主字体应缺 CJK 字形");
        assert!(e.push_fallback(crate::test_fonts::cjk()));
        assert!(e.glyph('父').is_some(), "注册回退面后必须重新判定缺字缓存");
    }

    /// advance 缓存必须与未缓存的 `glyph_advance_px` 给出**完全相同**的值。
    #[test]
    fn cached_advance_matches_the_uncached_formula() {
        let e = engine();
        let data = font();
        for ch in ['A', 'W', 'i', '0', ' '] {
            let Some(expected) = super::super::glyph_advance_px(&data, ch, 16.0) else {
                continue;
            };
            let first = e.advance(ch, 16.0);
            let second = e.advance(ch, 16.0);
            assert_eq!(first, expected, "{ch:?} 的首次 advance 与未缓存公式不一致");
            assert_eq!(second, expected, "{ch:?} 的缓存命中值发生变化");
        }
        // 同一缓存值在另一字号下按线性换算，仍与未缓存公式一致。
        let expected = super::super::glyph_advance_px(&data, 'W', 24.0).expect("W@24");
        assert_eq!(e.advance('W', 24.0), expected, "跨字号换算不一致");
    }

    #[test]
    fn advance_uses_the_resolved_fallback_face_units_per_em() {
        let mut e = engine();
        let fallback = crate::test_fonts::cjk();
        let expected_16 = super::super::glyph_advance_px(&fallback, '父', 16.0)
            .expect("CJK fixture must have an advance for U+7236");
        let expected_24 = super::super::glyph_advance_px(&fallback, '父', 24.0)
            .expect("CJK fixture must have an advance for U+7236 at 24px");

        // 先查询一次，让主字体把“缺字”写入 advance 缓存。
        assert!(e.face_for('父').is_none());
        let _ = e.advance('父', 16.0);

        assert!(e.push_fallback(fallback));
        assert_eq!(e.face_for('父'), Some(1));
        assert_eq!(
            e.advance('父', 16.0),
            expected_16,
            "回退面 advance 必须使用回退 face 自己的 hmtx / units_per_em"
        );
        assert_eq!(
            e.advance('父', 24.0),
            expected_24,
            "回退面在不同字号下必须保持同一比例"
        );
    }

    #[test]
    fn face_dimension_separates_the_same_glyph_id() {
        let mut e = engine();
        let data = font();
        let gid = super::super::glyph_id_of(&data, 'A').expect("A") as u32;
        // 注册一个真实回退面：face 1 = 同一份字体字节（内容相同也算**不同面**）。
        assert!(e.push_fallback(data.clone()), "回退面应可注册");
        assert_eq!(e.fallback_count(), 1);
        let p0 = {
            let g = e.glyph_keyed(GlyphKey::new(0, gid), 0).expect("face 0");
            (g.atlas_x, g.atlas_y)
        };
        let p1 = {
            let g = e.glyph_keyed(GlyphKey::new(1, gid), 0).expect("face 1");
            (g.atlas_x, g.atlas_y)
        };
        assert_ne!(p0, p1, "不同 face 的同号字形必须分开缓存");
    }

    /// **回归**：同一个字形键在不同 `px` 下必须是**不同位图**。
    ///
    /// shaping 路径按 `px_final` 排布，旧实现取位图时不带字号，于是 30px 的阿拉伯文
    /// 会"按 30px 排、用 15px 的图"：字符间距翻倍、字形只有一半大。
    #[test]
    fn glyph_keyed_at_uses_the_requested_size() {
        let mut e = engine();
        let data = font();
        let gid = super::super::glyph_id_of(&data, 'A').expect("A") as u32;
        let small = e
            .glyph_keyed_at(GlyphKey::new(0, gid), 0, 15.0)
            .expect("15px")
            .clone();
        let big = e
            .glyph_keyed_at(GlyphKey::new(0, gid), 0, 30.0)
            .expect("30px")
            .clone();
        assert!(
            big.height > small.height,
            "30px 的字形应比 15px 高：{} vs {}",
            big.height,
            small.height
        );
        assert!(
            big.width > small.width,
            "30px 的字形应比 15px 宽：{} vs {}",
            big.width,
            small.width
        );
    }

    /// **回归**：缓存键的量化字号必须与光栅化字号完全一致。
    ///
    /// 旧实现键用 `round()`、位图却按未取整的 `self.size` 光栅化；15.6px
    /// 与 16.0px 共用键 `16`，先插入的位图决定后续所有同键请求，画面会
    /// 随调用顺序变化。
    #[test]
    fn glyph_cache_key_and_rasterization_share_the_same_quantized_px() {
        let mut e = engine();
        let data = font();
        let gid = super::super::glyph_id_of(&data, 'A').expect("A") as u32;
        e.size = 15.6;
        let glyph = e
            .glyph_keyed(GlyphKey::new(0, gid), 0)
            .expect("15.6px glyph")
            .clone();
        let expected =
            super::super::rasterize_gid_phased(&data, u16::try_from(gid).expect("gid"), 16.0, 0)
                .expect("16px raster");
        assert_eq!(
            (glyph.width, glyph.height),
            (expected.width, expected.height),
            "键为 16 时位图必须按 16px 光栅化，而不是未取整的 15.6px"
        );
        let atlas = e.atlas();
        let stride = e.atlas_size() as usize * 4;
        let mut coverage = Vec::with_capacity((glyph.width * glyph.height) as usize);
        for y in 0..glyph.height {
            for x in 0..glyph.width {
                let i = (glyph.atlas_y as usize + y as usize) * stride
                    + (glyph.atlas_x as usize + x as usize) * 4;
                coverage.push(atlas[i]);
            }
        }
        assert_eq!(coverage, expected.coverage, "像素必须来自 16px 光栅化");
    }

    #[test]
    fn unknown_face_fails_closed_without_borrowing_primary_glyph_data() {
        let mut e = engine();
        let data = font();
        let gid = super::super::glyph_id_of(&data, 'A').expect("A") as u32;
        assert!(
            e.glyph_keyed(GlyphKey::new(7, gid), 0).is_none(),
            "未知 fallback slot 不得把 glyph id 交给主字体光栅化"
        );
    }

    #[test]
    fn fallback_chain_reports_coverage_per_char() {
        let mut e = engine();
        let data = font();
        // 固定主字体 DejaVu Sans 有拉丁、**没有 CJK**。
        assert_eq!(e.face_for('A'), Some(0), "拉丁应命中主字体");
        assert_eq!(e.face_for('中'), None, "DejaVu Sans 主字体没有 CJK 字形");
        // 注册同一个字体当回退面：它同样没有 CJK，链上仍找不到。
        assert!(e.push_fallback(data));
        assert_eq!(
            e.face_for('中'),
            None,
            "回退面也没有该字形时必须诚实返回 None"
        );
        // 拉丁仍然命中主字体（顺序优先，不会被回退面抢走）。
        assert_eq!(e.face_for('B'), Some(0));
    }

    #[test]
    fn coverage_query_reports_missing_glyphs() {
        let e = engine();
        assert_eq!(e.glyph_coverage('A'), GlyphCoverage::Present);
        assert_eq!(e.glyph_coverage('中'), GlyphCoverage::Missing);
        assert_eq!(e.missing_chars("A中中"), vec!['中']);
        assert_eq!(
            e.coverage_report("A中"),
            vec![crate::font::GlyphCoverageEntry {
                ch: '中',
                coverage: GlyphCoverage::Missing,
            }]
        );
    }

    #[test]
    fn coverage_requirement_excludes_shaper_only_scalars() {
        for ch in [
            '\u{200D}',  // ZWJ
            '\u{FE0F}',  // VS16
            '\u{E0067}', // emoji tag 序列中的 TAG LATIN SMALL LETTER G
            '\u{E007F}', // cancel tag
            '\u{E0100}', // VS17
            '\n',
        ] {
            assert!(
                !MyFontEngine::coverage_requires_glyph(ch),
                "U+{:04X} 由 shaper 解释，不应要求独立 cmap 字形",
                ch as u32
            );
        }
        for ch in ['A', '中', '\u{1F3FD}'] {
            assert!(
                MyFontEngine::coverage_requires_glyph(ch),
                "U+{:04X} 是可见字符，仍必须参与真实覆盖检查",
                ch as u32
            );
        }
    }

    #[test]
    fn coverage_classification_does_not_depend_on_installed_fonts() {
        let minus = '\u{2212}';
        assert_eq!(
            crate::font_engine::classify_glyph_coverage(|ch| ch == '-', minus),
            GlyphCoverage::Substituted { replacement: '-' }
        );
        assert!(
            crate::font_engine::classify_glyph_coverage(|_| false, minus) == GlyphCoverage::Missing
        );
        assert_eq!(
            crate::font_engine::classify_glyph_coverage(|ch| ch == 'A', 'A'),
            GlyphCoverage::Present
        );
    }

    #[test]
    fn cjk_fallback_removes_the_missing_report() {
        let mut e = engine();
        assert_eq!(e.glyph_coverage('中'), GlyphCoverage::Missing);
        assert!(e.push_fallback(crate::test_fonts::cjk()));
        assert_eq!(e.glyph_coverage('中'), GlyphCoverage::Present);
        assert!(
            e.coverage_report("中").is_empty(),
            "回退面补上后不能再报告缺字"
        );
    }

    #[test]
    fn invalid_fallback_bytes_are_rejected_without_touching_the_chain() {
        let mut e = engine();
        assert!(!e.push_fallback(vec![0u8; 16]), "坏字体应被拒绝");
        assert_eq!(e.fallback_count(), 0);
    }

    #[test]
    fn font_data_validation_rejects_empty_and_garbage() {
        assert!(!is_supported_font_data(&[]), "空字节不是字体");
        assert!(!is_supported_font_data(&[0u8; 16]), "随机字节不是字体");
    }

    #[test]
    fn font_data_validation_accepts_the_real_test_font() {
        let data = crate::test_fonts::latin();
        assert!(is_supported_font_data(&data), "真实测试字体应通过前置校验");
    }

    #[test]
    fn out_of_range_glyph_id_does_not_panic() {
        let mut e = engine();
        // u32 → u16 截断 + 必定不存在的 glyph id：允许失败，但不能 panic。
        let key = GlyphKey::new(0, u32::from(u16::MAX));
        let _ = e.glyph_keyed(key, 0);
    }

    #[test]
    fn glyph_cache_key_carries_the_exact_resolved_face() {
        let mut e = engine();
        let data = font();
        let gid = super::super::glyph_id_of(&data, 'A').expect("A") as u32;
        let expected = e.face_slot(0).expect("primary face").id().clone();
        e.glyph_keyed(GlyphKey::new(0, gid), 0)
            .expect("primary glyph");
        let key = e
            .cache
            .keys()
            .find(|key| key.glyph == gid && key.px == e.px_key())
            .expect("glyph cache entry");
        assert_eq!(key.face, expected, "glyph cache 必须保存 ResolvedFaceId");
        assert_eq!(
            e.glyph_cache_key_for_glyph_key(GlyphKey::new(0, gid), 0, e.px_key())
                .expect("known face")
                .face,
            expected
        );
    }

    #[test]
    fn fallback_face_glyph_cache_uses_that_faces_identity() {
        let mut e = engine();
        assert!(e.push_fallback(crate::test_fonts::cjk()));
        let fallback = e.face_slot(1).expect("fallback").clone();
        let gid = super::super::glyph_id_of_in_face(fallback.data(), fallback.face_index(), '中')
            .expect("CJK glyph") as u32;
        e.glyph_keyed(GlyphKey::new(1, gid), 0)
            .expect("fallback glyph");
        let key = e
            .cache
            .keys()
            .find(|key| key.glyph == gid)
            .expect("fallback cache entry");
        assert_eq!(key.face, *fallback.id());
        assert_eq!(key.face.face_index(), 0);
        assert_ne!(key.face.resource(), e.face_slot(0).unwrap().id().resource());
    }

    #[test]
    fn legacy_collection_fallback_registers_every_face_and_preserves_face_zero_compat() {
        let collection = crate::test_fonts::collection();
        let count = ttf_parser::fonts_in_collection(&collection).expect("collection face count");
        assert!(count >= 2, "fixture collection must contain multiple faces");

        let mut legacy = engine();
        assert!(legacy.push_fallback(collection.clone()));
        assert_eq!(
            legacy.fallback_count(),
            1,
            "旧入口必须保持只注册 face 0 的兼容语义"
        );
        assert_eq!(legacy.font_face_index_for(1), Some(0));

        let mut all = engine();
        assert_eq!(
            all.push_fallback_collection(collection.clone()),
            count as usize
        );
        assert_eq!(all.fallback_count(), count as usize);
        for face_index in 0..count {
            assert_eq!(
                all.font_face_index_for(1 + face_index as u16),
                Some(face_index)
            );
        }
        assert_eq!(
            all.face_slot(1).expect("face 0").id().resource(),
            all.face_slot(2).expect("face 1").id().resource(),
            "同一 collection 的各个 face 必须共享资源身份"
        );

        let before = all.fallback_count();
        assert_eq!(all.push_fallback_collection(vec![0u8; 32]), 0);
        assert!(!all.push_fallback_face(collection, count));
        assert_eq!(all.fallback_count(), before);
    }

    #[test]
    fn glyph_zero_cache_entries_are_scoped_by_resolved_face() {
        let mut e = engine();
        let data = font();
        assert!(e.push_fallback(data));
        let primary = e.face_slot(0).expect("primary").id().clone();
        let fallback = e.face_slot(1).expect("fallback").id().clone();

        e.glyph_keyed(GlyphKey::new(0, 0), 0)
            .expect("primary .notdef");
        e.glyph_keyed(GlyphKey::new(1, 0), 0)
            .expect("fallback .notdef");

        let faces: Vec<_> = e
            .cache
            .keys()
            .filter(|key| key.glyph == 0)
            .map(|key| key.face.clone())
            .collect();
        assert!(faces.contains(&primary));
        assert!(faces.contains(&fallback));
        assert_ne!(primary, fallback);
    }

    #[test]
    fn context_rebinding_invalidates_cache_and_changes_shaping_identity() {
        let mut e = engine();
        let old_identity = e.font_context_identity();
        let old_shaping = e.shaping_identity();
        let _ = e.glyph('A').expect("glyph");
        assert!(e.glyph_count() > 0);

        let new_context = FontContextIdentity::from_nonzero(7001).expect("context");
        e.rebind_font_context(new_context).expect("rebind context");
        assert_eq!(e.font_context_identity(), new_context);
        assert_ne!(e.font_context_identity(), old_identity);
        assert_eq!(e.glyph_count(), 0, "上下文变化必须使旧图集缓存失效");
        assert_ne!(
            e.shaping_identity().face_set,
            old_shaping.face_set,
            "face-set 指纹必须包含 context identity"
        );
        assert_eq!(e.face_slot(0).unwrap().id().context(), new_context);
    }

    #[test]
    fn shaping_identity_tracks_request_and_face_order() {
        let base = engine();
        let base_identity = base.shaping_identity();
        let changed_request = engine()
            .with_font_selection(
                FontFamily::new("Other"),
                FontWeight::BOLD,
                FontStyle::Italic,
            )
            .shaping_identity();
        assert_ne!(
            changed_request.request, base_identity.request,
            "family/weight/style 必须进入 shaping request 指纹"
        );

        let mut ordered = base;
        let context = ordered.font_context_identity();
        let first = Arc::new(
            FaceSlot::from_bytes(context, font(), 0, VariationKey::empty()).expect("first"),
        );
        let second = Arc::new(
            FaceSlot::from_bytes(context, crate::test_fonts::cjk(), 0, VariationKey::empty())
                .expect("second"),
        );
        ordered.faces = vec![Arc::clone(&first), Arc::clone(&second)];
        let forward = ordered.shaping_identity();
        ordered.faces = vec![second, first];
        let reversed = ordered.shaping_identity();
        assert_ne!(
            forward.face_set, reversed.face_set,
            "fallback face 顺序必须改变 face-set 指纹"
        );
        assert_eq!(
            forward.request, reversed.request,
            "仅重排 face 不应改变请求轴指纹"
        );
    }

    #[test]
    fn shaping_identity_tracks_each_request_axis_independently() {
        let selected = |family, weight, style| engine().with_font_selection(family, weight, style);
        let base_identity = selected(
            FontFamily::new("DejaVu Sans"),
            FontWeight::NORMAL,
            FontStyle::Normal,
        )
        .shaping_identity();
        let changed_family = selected(
            FontFamily::new("Other"),
            FontWeight::NORMAL,
            FontStyle::Normal,
        )
        .shaping_identity();
        let changed_weight = selected(
            FontFamily::new("DejaVu Sans"),
            FontWeight::BOLD,
            FontStyle::Normal,
        )
        .shaping_identity();
        let changed_style = selected(
            FontFamily::new("DejaVu Sans"),
            FontWeight::NORMAL,
            FontStyle::Italic,
        )
        .shaping_identity();

        assert_ne!(base_identity.request, changed_family.request);
        assert_ne!(base_identity.request, changed_weight.request);
        assert_ne!(base_identity.request, changed_style.request);
    }

    #[test]
    fn shaping_identity_changes_when_a_fallback_face_is_added() {
        let mut engine = engine();
        let before = engine.shaping_identity();
        assert!(engine.push_fallback(crate::test_fonts::cjk()));
        let after = engine.shaping_identity();
        assert_ne!(
            before.face_set, after.face_set,
            "新增 fallback face 必须改变 shaped cache 的 face-set 指纹"
        );
    }

    #[test]
    fn explicit_face_helpers_use_the_requested_collection_face() {
        let data = font();
        let gid = super::super::glyph_id_of(&data, 'A').expect("A");
        assert!(super::super::rasterize_gid_phased_in_face(&data, 0, gid, 16.0, 0).is_some());
        assert!(
            super::super::rasterize_gid_phased_in_face(&data, 1, gid, 16.0, 0).is_none(),
            "非 collection TTF 的 face 1 必须被 ttf-parser 拒绝"
        );
        assert!(super::super::glyph_advance_px_in_face(&data, 0, 'A', 16.0).is_some());
        assert!(super::super::glyph_advance_px_in_face(&data, 1, 'A', 16.0).is_none());
    }

    #[test]
    fn primary_font_metrics_come_from_the_primary_face_slot() {
        let e = engine();
        let slot = e.face_slot(0).expect("primary").clone();
        let px = 23.0;
        let metrics = e.primary_font_metrics(px).expect("canonical metrics");
        assert_eq!(metrics, slot.metrics().to_logical_px(px));
        assert_eq!(metrics.units_per_em(), slot.metrics().units_per_em());
        assert!(
            metrics.units_per_em() > 0,
            "规范度量必须携带真实 units_per_em"
        );
    }

    #[test]
    fn font_metrics_for_face_tracks_each_registered_slot() {
        let mut e = engine();
        assert!(e.push_fallback(crate::test_fonts::cjk()));
        let px = 15.0;
        let primary = e.face_slot(0).expect("primary").clone();
        let fallback = e.face_slot(1).expect("fallback").clone();
        assert_eq!(
            e.font_metrics_for_face(0, px),
            Some(primary.metrics().to_logical_px(px))
        );
        assert_eq!(
            e.font_metrics_for_face(1, px),
            Some(fallback.metrics().to_logical_px(px))
        );
        assert_ne!(
            e.font_metrics_for_face(0, px),
            e.font_metrics_for_face(1, px),
            "each face must report its own metrics"
        );
        assert_eq!(e.font_metrics_for_face(2, px), None);
    }

    #[test]
    fn shaping_and_rasterization_faces_resolve_to_the_same_slot() {
        let mut e = engine();
        assert!(e.push_fallback(crate::test_fonts::cjk()));
        let slot = e.face_slot(1).expect("fallback slot").clone();
        let face = FontEngine::shaping_face(&e, 1).expect("shaping face");
        assert_eq!(
            face.resolved_face(),
            Some(slot.id()),
            "shaping face 必须携带同一个 ResolvedFaceId"
        );
        assert_eq!(
            face.data().as_ptr(),
            slot.data().as_ptr(),
            "rustybuzz 必须拿到该 slot 的完整字节，而不是按 family 重新查字体"
        );
        assert_eq!(face.data().len(), slot.data().len());
        assert_eq!(face.face_index(), slot.face_index());
        assert_eq!(
            slot.face_index(),
            0,
            "单 face TTF 的 collection face index 固定为 0"
        );

        let gid = super::super::glyph_id_of_in_face(slot.data(), slot.face_index(), '中')
            .expect("CJK glyph") as u32;
        e.glyph_keyed(GlyphKey::new(1, gid), 0)
            .expect("fallback glyph");
        let key = e
            .cache
            .keys()
            .find(|key| key.glyph == gid)
            .expect("glyph cache entry");
        assert_eq!(
            key.face,
            *slot.id(),
            "glyph cache 必须绑定 shaping 同一 slot 的完整 ResolvedFaceId"
        );
        assert_eq!(key.face.face_index(), slot.face_index());
    }

    #[test]
    fn variable_instances_get_distinct_cache_and_shaping_identities() {
        let context = FontContextIdentity::allocate().expect("context");
        let resource = Arc::new(
            crate::backend_font::FontResourceSnapshot::from_bytes(crate::test_fonts::variable())
                .expect("variable resource"),
        );
        let light_key = VariationKey::new([(*b"wght", 400.0)]);
        let bold_key = VariationKey::new([(*b"wght", 700.0)]);
        let light_slot = Arc::new(
            FaceSlot::from_resource(context, Arc::clone(&resource), 0, light_key.clone())
                .expect("wght 400 slot"),
        );
        let bold_slot = Arc::new(
            FaceSlot::from_resource(context, Arc::clone(&resource), 0, bold_key.clone())
                .expect("wght 700 slot"),
        );

        let cell = Size::new(8.0, 16.0);
        let mut light =
            MyFontEngine::from_face_slot(Arc::clone(&light_slot), 16.0, cell).expect("light");
        let mut bold =
            MyFontEngine::from_face_slot(Arc::clone(&bold_slot), 16.0, cell).expect("bold");

        assert_ne!(
            light.shaping_identity().face_set,
            bold.shaping_identity().face_set,
            "face-set 指纹必须区分同一资源的不同变体实例"
        );
        assert_ne!(
            light.shaping_identity().variation,
            bold.shaping_identity().variation,
            "variation 指纹必须区分轴值"
        );
        assert_eq!(
            light.primary_font_metrics(16.0),
            Some(light_slot.metrics().to_logical_px(16.0)),
            "引擎度量必须来自该 slot 的实例度量"
        );
        assert_eq!(
            bold.primary_font_metrics(16.0),
            Some(bold_slot.metrics().to_logical_px(16.0))
        );
        assert_ne!(
            FontEngine::advance(&light, 'H', 16.0),
            FontEngine::advance(&bold, 'H', 16.0),
            "advance() 必须读取主 slot 实例的 HVAR 推进"
        );

        fn atlas_snapshot(engine: &mut MyFontEngine, gid: u32) -> (f32, Vec<u8>) {
            let info = engine.glyph_keyed(GlyphKey::new(0, gid), 0).expect("glyph");
            let (advance, width, height, atlas_x, atlas_y) = (
                info.advance,
                info.width,
                info.height,
                info.atlas_x,
                info.atlas_y,
            );
            let stride = engine.atlas_size() as usize * 4;
            let mut pixels = Vec::with_capacity((width * height) as usize);
            for y in 0..height {
                for x in 0..width {
                    let offset = (atlas_y as usize + y as usize) * stride
                        + (atlas_x as usize + x as usize) * 4;
                    pixels.push(engine.atlas()[offset]);
                }
            }
            (advance, pixels)
        }

        let gid = super::super::glyph_id_of_in_face(light_slot.data(), 0, 'H').expect("H") as u32;
        let light_info = atlas_snapshot(&mut light, gid);
        let bold_info = atlas_snapshot(&mut bold, gid);
        assert_ne!(light_info.0, bold_info.0, "图集字形推进必须来自各自实例");
        assert_ne!(
            light_info.1, bold_info.1,
            "图集覆盖度必须来自各自实例的 gvar 轮廓"
        );

        let light_cached = light
            .cache
            .keys()
            .find(|key| key.glyph == gid)
            .expect("light cache entry");
        let bold_cached = bold
            .cache
            .keys()
            .find(|key| key.glyph == gid)
            .expect("bold cache entry");
        assert_eq!(light_cached.face.variation(), &light_key);
        assert_eq!(bold_cached.face.variation(), &bold_key);
        assert_ne!(
            light_cached.face, bold_cached.face,
            "字形缓存键必须区分 variation identity"
        );
    }

    fn collection_slots() -> (
        FontContextIdentity,
        Arc<crate::backend_font::FontResourceSnapshot>,
        Arc<FaceSlot>,
        Arc<FaceSlot>,
    ) {
        let context = FontContextIdentity::allocate().expect("context");
        let resource = Arc::new(
            crate::backend_font::FontResourceSnapshot::from_bytes(crate::test_fonts::collection())
                .expect("TTC resource"),
        );
        let face_zero = Arc::new(
            FaceSlot::from_resource(context, Arc::clone(&resource), 0, VariationKey::empty())
                .expect("TTC face 0"),
        );
        let face_one = Arc::new(
            FaceSlot::from_resource(context, Arc::clone(&resource), 1, VariationKey::empty())
                .expect("TTC face 1"),
        );
        (context, resource, face_zero, face_one)
    }

    fn atlas_pixels(engine: &MyFontEngine, info: &GlyphInfo) -> Vec<u8> {
        let stride = engine.atlas_size() as usize * 4;
        let mut pixels = Vec::with_capacity((info.width * info.height) as usize);
        for y in 0..info.height {
            for x in 0..info.width {
                let offset = (info.atlas_y as usize + y as usize) * stride
                    + (info.atlas_x as usize + x as usize) * 4;
                pixels.push(engine.atlas()[offset]);
            }
        }
        pixels
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn ttc_nonzero_face_shapes_and_rasterizes_with_the_same_face_index() {
        let (_context, resource, face_zero, face_one) = collection_slots();
        let cell = y901_ui::Size::new(8.0, 16.0);
        let mut engine_zero =
            MyFontEngine::from_face_slot(face_zero.clone(), 16.0, cell).expect("face 0 engine");
        let mut engine_one =
            MyFontEngine::from_face_slot(face_one.clone(), 16.0, cell).expect("face 1 engine");

        assert_eq!(engine_zero.font_face_index_for(0), Some(0));
        assert_eq!(engine_one.font_face_index_for(0), Some(1));
        let shaping_face = FontEngine::shaping_face(&engine_one, 0).expect("shaping face");
        assert_eq!(shaping_face.face_index(), 1);
        assert_eq!(shaping_face.resolved_face(), Some(face_one.id()));

        let shaped_zero =
            crate::text::shape_run_in_face(face_zero.data(), face_zero.face_index(), "A", 16.0, 0)
                .expect("shape face 0");
        let shaped_one =
            crate::text::shape_run_in_face(face_one.data(), face_one.face_index(), "A", 16.0, 0)
                .expect("shape face 1");
        assert_eq!(shaped_one.glyphs.len(), 1);
        assert_eq!(
            shaped_one.glyphs[0].key.face, 0,
            "fallback slot stays separate"
        );
        let expected_gid =
            super::super::glyph_id_of_in_face(resource.data(), 1, 'A').expect("face 1 cmap A");
        assert_eq!(shaped_one.glyphs[0].key.glyph, u32::from(expected_gid));

        let expected_advance =
            super::super::glyph_advance_px_in_face(resource.data(), 1, 'A', 16.0)
                .expect("face 1 advance");
        assert!((shaped_one.width - expected_advance).abs() < 0.01);
        assert!(
            (shaped_one.width - shaped_zero.width).abs() > 0.1,
            "face 1 (Mono) and face 0 (Sans) advances must differ"
        );

        let glyph_one = shaped_one.glyphs[0].key;
        let info_one = engine_one
            .glyph_keyed(glyph_one, 0)
            .expect("rasterize face 1 glyph")
            .clone();
        let info_zero = engine_zero
            .glyph_keyed(shaped_zero.glyphs[0].key, 0)
            .expect("rasterize face 0 glyph")
            .clone();
        let direct_one =
            super::super::rasterize_gid_phased_in_face(resource.data(), 1, expected_gid, 16.0, 0)
                .expect("direct face 1 rasterization");
        assert_eq!(direct_one.width, info_one.width);
        assert_eq!(direct_one.height, info_one.height);
        assert_eq!(direct_one.bearing_x, info_one.bearing_x);
        assert_eq!(direct_one.bearing_y, info_one.bearing_y);
        assert_eq!(direct_one.coverage, atlas_pixels(&engine_one, &info_one));
        assert!(
            (info_one.advance - expected_advance).abs() < 0.01,
            "rasterization must use face 1 advance"
        );
        assert!(
            (info_one.advance - info_zero.advance).abs() > 0.1,
            "face 0 and face 1 must not share rasterization metrics"
        );

        let cached = engine_one
            .cache
            .keys()
            .find(|key| key.glyph == u32::from(expected_gid))
            .expect("glyph cache entry");
        assert_eq!(cached.face.face_index(), 1);
        assert_eq!(&cached.face, face_one.id());
    }

    #[test]
    fn ttc_face_zero_matches_the_standalone_ttf_source() {
        let (context, resource, face_zero, _face_one) = collection_slots();
        let _ = &resource;
        let standalone = Arc::new(
            FaceSlot::from_bytes(
                context,
                crate::test_fonts::latin(),
                0,
                VariationKey::empty(),
            )
            .expect("standalone TTF"),
        );
        assert_eq!(face_zero.face_index(), standalone.face_index());
        assert_eq!(face_zero.metrics(), standalone.metrics());

        let cell = y901_ui::Size::new(8.0, 16.0);
        let mut from_ttf =
            MyFontEngine::from_face_slot(standalone, 16.0, cell).expect("TTF engine");
        let mut from_ttc = MyFontEngine::from_face_slot(face_zero, 16.0, cell).expect("TTC engine");
        let glyph_ttf = from_ttf.glyph('A').expect("A from TTF").clone();
        let glyph_ttc = from_ttc.glyph('A').expect("A from TTC").clone();
        assert_eq!(glyph_ttf.width, glyph_ttc.width);
        assert_eq!(glyph_ttf.height, glyph_ttc.height);
        assert_eq!(glyph_ttf.bearing_x, glyph_ttc.bearing_x);
        assert_eq!(glyph_ttf.bearing_y, glyph_ttc.bearing_y);
        assert_eq!(glyph_ttf.advance, glyph_ttc.advance);
        assert_eq!(
            atlas_pixels(&from_ttf, &glyph_ttf),
            atlas_pixels(&from_ttc, &glyph_ttc),
            "TTC face 0 and its source TTF must rasterize identically"
        );

        #[cfg(feature = "shaping")]
        {
            let shaped_ttf =
                crate::text::shape_run(crate::test_fonts::LATIN, "AV", 16.0, 0).expect("shape TTF");
            let shaped_ttc = crate::text::shape_run_in_face(resource.data(), 0, "AV", 16.0, 0)
                .expect("shape TTC face 0");
            assert_eq!(shaped_ttf.width, shaped_ttc.width);
            assert_eq!(
                shaped_ttf
                    .glyphs
                    .iter()
                    .map(|glyph| glyph.key.glyph)
                    .collect::<Vec<_>>(),
                shaped_ttc
                    .glyphs
                    .iter()
                    .map(|glyph| glyph.key.glyph)
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn new_with_face_uses_requested_collection_face_and_rejects_out_of_range() {
        let data = crate::test_fonts::collection();
        let cell = y901_ui::Size::new(8.0, 16.0);
        let face_zero =
            MyFontEngine::new_with_face(data.clone(), 0, 16.0, cell).expect("face 0 engine");
        let face_one =
            MyFontEngine::new_with_face(data.clone(), 1, 16.0, cell).expect("face 1 engine");

        assert_eq!(face_zero.font_face_index_for(0), Some(0));
        assert_eq!(face_one.font_face_index_for(0), Some(1));
        assert_ne!(
            face_zero.face_slot(0).expect("face 0").id(),
            face_one.face_slot(0).expect("face 1").id(),
            "non-zero collection faces must have distinct resolved identities"
        );

        let Err(error) = MyFontEngine::new_with_face(data, 99, 16.0, cell) else {
            panic!("out-of-range collection face must fail closed");
        };
        assert!(error.contains("out of range"), "{error}");
        assert!(error.contains("TTC"), "{error}");
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn cff_otc_faces_shape_and_rasterize_with_distinct_outlines() {
        let context = FontContextIdentity::allocate().expect("context");
        let resource = Arc::new(
            crate::backend_font::FontResourceSnapshot::from_bytes(
                crate::test_fonts::cff_collection(),
            )
            .expect("CFF OTC resource"),
        );

        let parsed_zero = ttf_parser::Face::parse(resource.data(), 0).expect("CFF face 0");
        let parsed_one = ttf_parser::Face::parse(resource.data(), 1).expect("CFF face 1");
        assert!(
            parsed_zero.tables().cff.is_some() && parsed_zero.tables().glyf.is_none(),
            "face 0 must be a real CFF outline, not TrueType glyf"
        );
        assert!(
            parsed_one.tables().cff.is_some() && parsed_one.tables().glyf.is_none(),
            "face 1 must be a real CFF outline, not TrueType glyf"
        );
        assert!(
            ttf_parser::Face::parse(resource.data(), 2).is_err(),
            "an out-of-range CFF collection face must fail closed"
        );

        let face_zero = Arc::new(
            FaceSlot::from_resource(context, Arc::clone(&resource), 0, VariationKey::empty())
                .expect("CFF OTC face 0"),
        );
        let face_one = Arc::new(
            FaceSlot::from_resource(context, Arc::clone(&resource), 1, VariationKey::empty())
                .expect("CFF OTC face 1"),
        );
        assert_eq!(face_zero.id().resource(), face_one.id().resource());
        assert_ne!(face_zero.id(), face_one.id());
        assert_eq!(face_zero.face_index(), 0);
        assert_eq!(face_one.face_index(), 1);

        let shaped_zero = crate::text::shape_run_in_face(resource.data(), 0, "A", 16.0, 0)
            .expect("shape CFF face 0");
        let shaped_one = crate::text::shape_run_in_face(resource.data(), 1, "A", 16.0, 0)
            .expect("shape CFF face 1");
        assert_eq!(shaped_zero.glyphs.len(), 1);
        assert_eq!(shaped_one.glyphs.len(), 1);

        let advance_zero = super::super::glyph_advance_px_in_face(resource.data(), 0, 'A', 16.0)
            .expect("CFF face 0 advance");
        let advance_one = super::super::glyph_advance_px_in_face(resource.data(), 1, 'A', 16.0)
            .expect("CFF face 1 advance");
        assert!((shaped_zero.width - advance_zero).abs() < 0.01);
        assert!((shaped_one.width - advance_one).abs() < 0.01);
        assert!(
            (advance_one - advance_zero).abs() > 1.0,
            "the two CFF faces must expose their own advances"
        );

        let gid_zero =
            super::super::glyph_id_of_in_face(resource.data(), 0, 'A').expect("CFF face 0 cmap A");
        let gid_one =
            super::super::glyph_id_of_in_face(resource.data(), 1, 'A').expect("CFF face 1 cmap A");
        let raster_zero =
            super::super::rasterize_gid_phased_in_face(resource.data(), 0, gid_zero, 16.0, 0)
                .expect("rasterize CFF face 0");
        let raster_one =
            super::super::rasterize_gid_phased_in_face(resource.data(), 1, gid_one, 16.0, 0)
                .expect("rasterize CFF face 1");
        assert!((raster_zero.advance - advance_zero).abs() < 0.01);
        assert!((raster_one.advance - advance_one).abs() < 0.01);
        assert_ne!(
            (raster_zero.width, raster_zero.height),
            (raster_one.width, raster_one.height),
            "different CFF outlines must produce different raster bounds"
        );

        let cell = y901_ui::Size::new(8.0, 16.0);
        let mut engine_zero =
            MyFontEngine::from_face_slot(Arc::clone(&face_zero), 16.0, cell).expect("engine 0");
        let mut engine_one =
            MyFontEngine::from_face_slot(Arc::clone(&face_one), 16.0, cell).expect("engine 1");
        let info_zero = engine_zero
            .glyph_keyed(shaped_zero.glyphs[0].key, 0)
            .expect("engine glyph 0")
            .clone();
        let info_one = engine_one
            .glyph_keyed(shaped_one.glyphs[0].key, 0)
            .expect("engine glyph 1")
            .clone();
        assert!((info_zero.advance - advance_zero).abs() < 0.01);
        assert!((info_one.advance - advance_one).abs() < 0.01);
        assert_ne!(
            atlas_pixels(&engine_zero, &info_zero),
            atlas_pixels(&engine_one, &info_one),
            "the engine must rasterize the selected CFF face, not a shared fallback"
        );
        let cached_one = engine_one
            .cache
            .keys()
            .find(|key| key.glyph == u32::from(gid_one))
            .expect("CFF face 1 glyph cache entry");
        assert_eq!(cached_one.face.face_index(), 1);
        assert_eq!(&cached_one.face, face_one.id());
    }
}

#[cfg(test)]
mod fallback_resolver_tests {
    use super::*;

    fn engine_with(primary: Vec<u8>, fallbacks: impl IntoIterator<Item = Vec<u8>>) -> MyFontEngine {
        let (cw, ch) = crate::cell_metrics_for(16.0);
        let mut engine = MyFontEngine::new(primary, 16.0, y901_ui::Size::new(cw, ch))
            .expect("primary fixture must parse");
        for fallback in fallbacks {
            assert!(
                engine.push_fallback(fallback),
                "fallback fixture must parse"
            );
        }
        engine
    }

    fn assert_fully_covered_on(resolution: &ClusterResolution, slot: u16, face: &ResolvedFaceId) {
        assert_eq!(resolution.render_slot(), slot);
        assert_eq!(resolution.render_face(), face);
        match resolution.coverage() {
            ClusterCoverage::FullyCovered { face: covered } => assert_eq!(covered, face),
            other => panic!("expected FullyCovered on slot {slot}, got {other:?}"),
        }
        assert!(resolution.missing_anywhere().is_empty());
    }

    #[test]
    fn sequence_probe_targets_only_context_required_scripts_and_clusters() {
        assert!(!MyFontEngine::needs_sequence_probe("A"));
        assert!(!MyFontEngine::needs_sequence_probe("\u{05D0}"));
        assert!(!MyFontEngine::needs_sequence_probe("\u{1F44D}"));
        assert!(MyFontEngine::needs_sequence_probe("A\u{FE0F}"));
        assert!(MyFontEngine::needs_sequence_probe("\u{2764}\u{FE0F}"));
        assert!(MyFontEngine::needs_sequence_probe("\u{845B}\u{E0100}"));
        assert!(MyFontEngine::needs_sequence_probe("\u{1820}\u{180B}"));
        assert!(MyFontEngine::needs_sequence_probe("\u{0645}"));
        assert!(MyFontEngine::needs_sequence_probe("\u{0915}"));
        assert!(MyFontEngine::needs_sequence_probe("\u{1820}"));
        assert!(MyFontEngine::needs_sequence_probe("\u{05D0}\u{05B0}"));
        assert!(MyFontEngine::needs_sequence_probe("A\u{0301}"));
        assert!(MyFontEngine::needs_sequence_probe(
            "\u{1F468}\u{200D}\u{1F469}"
        ));
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn variation_selector_sequences_require_explicit_uvs_or_substitution_evidence() {
        let plain = engine_with(crate::test_fonts::latin(), []);
        let primary = plain.face_slot(0).expect("primary").id().clone();
        let unsupported = plain
            .resolve_cluster("A\u{FE0F}")
            .expect("A + VS16 resolution");
        assert_eq!(
            unsupported.coverage(),
            &ClusterCoverage::SequenceUnsupported { face: primary },
            "非复杂脚本的 VS 序列不能跳过 shaping 探针直接宣称完整覆盖"
        );

        let emoji = engine_with(crate::test_fonts::cjk(), [crate::test_fonts::emoji()]);
        let emoji_face = emoji.face_slot(1).expect("emoji fallback").id().clone();
        let heart = emoji
            .resolve_cluster("\u{2764}\u{FE0F}")
            .expect("heart + VS16 resolution");
        assert_eq!(heart.render_slot(), 1, "基字覆盖应定位到 emoji face");
        assert_eq!(
            heart.coverage(),
            &ClusterCoverage::SequenceUnsupported {
                face: emoji_face.clone()
            },
            "缺少显式 UVS 或真实替换时，不能仅凭基字与零宽 VS 字形宣称完整支持"
        );

        let text_presentation = emoji
            .resolve_cluster("\u{2764}\u{FE0E}")
            .expect("heart + VS15 resolution");
        assert_eq!(
            text_presentation.render_slot(),
            1,
            "基字覆盖应定位到 emoji face"
        );
        assert_eq!(
            text_presentation.coverage(),
            &ClusterCoverage::FullyCovered { face: emoji_face },
            "cmap format-14 默认 UVS 即使不改变 glyph id，也是显式变化序列支持"
        );
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn sparse_joining_fixtures_pass_self_pair_context_probe() {
        for (bytes, cluster, name) in [
            (crate::test_fonts::arabic_meem(), "\u{0645}", "meem"),
            (crate::test_fonts::arabic_ra(), "\u{0631}", "ra"),
        ] {
            let engine = engine_with(bytes, []);
            let face = engine.face_slot(0).expect("face").id().clone();
            let resolution = engine
                .resolve_cluster(cluster)
                .unwrap_or_else(|| panic!("resolve {name}"));
            assert_fully_covered_on(&resolution, 0, &face);
        }
    }

    #[test]
    fn arabic_joining_context_keeps_one_face_across_partial_primary() {
        let engine = engine_with(
            crate::test_fonts::arabic_meem(),
            [crate::test_fonts::latin()],
        );
        let primary = engine.face_slot(0).expect("primary").id().clone();
        let fallback = engine.face_slot(1).expect("fallback").id().clone();
        assert_eq!(engine.face_for('\u{0645}'), Some(0));
        assert_eq!(engine.face_for('\u{0631}'), Some(1));
        let single = engine.resolve_cluster("\u{0645}").expect("single meem");
        assert_fully_covered_on(&single, 0, &primary);

        let text = "مرحبا";
        assert_eq!(text.len(), 10);
        for range in [0..2, 2..4, 4..6, 6..8, 8..10] {
            let resolution = engine
                .resolve_cluster_in_text(text, range.clone())
                .unwrap_or_else(|| panic!("resolution for {range:?}"));
            assert_fully_covered_on(&resolution, 1, &fallback);
        }
    }

    #[test]
    fn indic_context_keeps_conservative_same_face_and_whole_grapheme_coverage() {
        let engine = engine_with(
            crate::test_fonts::devanagari_ka(),
            [crate::test_fonts::devanagari()],
        );
        let fallback = engine.face_slot(1).expect("fallback").id().clone();
        let single = engine.resolve_cluster("क").expect("single ka");
        #[cfg(feature = "shaping")]
        assert_fully_covered_on(&single, 1, &fallback);
        #[cfg(not(feature = "shaping"))]
        {
            let primary = engine.face_slot(0).expect("primary").id().clone();
            assert_fully_covered_on(&single, 0, &primary);
        }

        let text = "कष";
        assert_eq!(text.len(), 6);
        for range in [0..3, 3..6] {
            let resolution = engine
                .resolve_cluster_in_text(text, range.clone())
                .unwrap_or_else(|| panic!("resolution for {range:?}"));
            assert_fully_covered_on(&resolution, 1, &fallback);
        }

        let vowel = "कि";
        assert_eq!(crate::text::cluster_boundaries(vowel), vec![0, vowel.len()]);
        let resolution = engine
            .resolve_cluster_in_text(vowel, 0..vowel.len())
            .expect("whole grapheme resolution");
        assert_fully_covered_on(&resolution, 1, &fallback);
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn cmap_only_complex_script_faces_reject_sequence_support_and_fall_back() {
        let arabic_only = engine_with(crate::test_fonts::arabic_meem_cmap_only(), []);
        let arabic_primary = arabic_only.face_slot(0).expect("primary").id().clone();
        let meem = arabic_only.resolve_cluster("\u{0645}").expect("meem");
        assert_eq!(meem.render_slot(), 0);
        assert_eq!(meem.render_face(), &arabic_primary);
        assert_eq!(
            meem.coverage(),
            &ClusterCoverage::SequenceUnsupported {
                face: arabic_primary.clone(),
            }
        );

        let arabic_fallback = engine_with(
            crate::test_fonts::arabic_meem_cmap_only(),
            [crate::test_fonts::latin()],
        );
        let fallback_face = arabic_fallback
            .face_slot(1)
            .expect("Arabic fallback")
            .id()
            .clone();
        let meem = arabic_fallback
            .resolve_cluster("\u{0645}")
            .expect("meem fallback");
        assert_fully_covered_on(&meem, 1, &fallback_face);
        let text = "مر";
        for range in [0..2, 2..4] {
            let resolution = arabic_fallback
                .resolve_cluster_in_text(text, range)
                .expect("Arabic context fallback");
            assert_fully_covered_on(&resolution, 1, &fallback_face);
        }

        let indic_only = engine_with(crate::test_fonts::devanagari_ka_cmap_only(), []);
        let indic_primary = indic_only.face_slot(0).expect("primary").id().clone();
        let ka = indic_only.resolve_cluster("क").expect("ka");
        assert_eq!(ka.render_slot(), 0);
        assert_eq!(ka.render_face(), &indic_primary);
        assert_eq!(
            ka.coverage(),
            &ClusterCoverage::SequenceUnsupported {
                face: indic_primary.clone(),
            }
        );

        let indic_fallback = engine_with(
            crate::test_fonts::devanagari_ka_cmap_only(),
            [crate::test_fonts::devanagari()],
        );
        let fallback_face = indic_fallback
            .face_slot(1)
            .expect("Devanagari fallback")
            .id()
            .clone();
        let ka = indic_fallback.resolve_cluster("क").expect("ka fallback");
        assert_fully_covered_on(&ka, 1, &fallback_face);
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn representative_complex_sequences_require_real_context_shaping() {
        let arabic = engine_with(crate::test_fonts::latin(), []);
        let arabic_face = arabic.face_slot(0).expect("Arabic face").id().clone();
        for text in ["بب", "م\u{0651}", "مر"] {
            let cluster = if text == "مر" { "م" } else { text };
            let range = 0..cluster.len();
            let resolution = arabic
                .resolve_cluster_in_text(text, range)
                .unwrap_or_else(|| panic!("Arabic sequence resolution for {text:?}"));
            assert_fully_covered_on(&resolution, 0, &arabic_face);
        }

        let devanagari = engine_with(crate::test_fonts::devanagari(), []);
        let indic_face = devanagari.face_slot(0).expect("Indic face").id().clone();
        for text in ["कि", "क्ष"] {
            let resolution = devanagari
                .resolve_cluster(text)
                .unwrap_or_else(|| panic!("Indic sequence resolution for {text:?}"));
            assert_fully_covered_on(&resolution, 0, &indic_face);
        }
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn runs_decide_complex_context_and_are_part_of_the_plan_cache_key() {
        let engine = engine_with(
            crate::test_fonts::arabic_meem(),
            [crate::test_fonts::arabic_ra()],
        );
        let primary = engine.face_slot(0).expect("primary").id().clone();
        let fallback = engine.face_slot(1).expect("fallback").id().clone();
        let text = "مر";
        assert_eq!(text.len(), 4);

        let joined = engine
            .resolve_cluster_in_text(text, 0..2)
            .expect("joined meem");
        assert_fully_covered_on(&joined, 0, &primary);
        let joined_ra = engine
            .resolve_cluster_in_text(text, 2..4)
            .expect("joined ra");
        assert_eq!(joined_ra.render_slot(), 0);
        assert_eq!(joined_ra.render_face(), &primary);
        assert_eq!(
            joined_ra.coverage(),
            &ClusterCoverage::ContextUnsafe {
                reason: ContextUnsafeReason::ComplexScriptContext,
            }
        );
        assert!(joined_ra.missing_anywhere().is_empty());
        assert_eq!(joined_ra.candidate_faces(), std::slice::from_ref(&fallback));

        let split = [
            crate::text::ShapingRun {
                range: 0..2,
                rtl: true,
            },
            crate::text::ShapingRun {
                range: 2..4,
                rtl: true,
            },
        ];
        let split_meem = engine
            .resolve_cluster_in_text_with_runs(text, &split, 0..2)
            .expect("split meem");
        assert_fully_covered_on(&split_meem, 0, &primary);
        let split_ra = engine
            .resolve_cluster_in_text_with_runs(text, &split, 2..4)
            .expect("split ra");
        assert_fully_covered_on(&split_ra, 1, &fallback);

        // The single-run plan must still be cached independently of the split plan.
        let joined_again = engine
            .resolve_cluster_in_text(text, 2..4)
            .expect("cached joined ra");
        assert_eq!(joined_again.coverage(), joined_ra.coverage());
        assert_eq!(joined_again.render_slot(), 0);
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn split_fragments_inside_one_grapheme_reuse_the_grapheme_resolution() {
        let engine = engine_with(
            crate::test_fonts::latin(),
            [crate::test_fonts::emoji_family_no_zwj()],
        );
        let fallback = engine.face_slot(1).expect("fallback").id().clone();
        let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}";
        assert_eq!(family.len(), 25);
        let full = engine
            .resolve_cluster_in_text(family, 0..family.len())
            .expect("whole family resolution");
        assert_eq!(full.render_slot(), 1);
        assert_eq!(full.render_face(), &fallback);
        assert_eq!(
            full.coverage(),
            &ClusterCoverage::SequenceUnsupported {
                face: fallback.clone(),
            }
        );

        let runs = [
            crate::text::ShapingRun {
                range: 0..4,
                rtl: false,
            },
            crate::text::ShapingRun {
                range: 4..25,
                rtl: false,
            },
        ];
        for range in [0..4, 4..7] {
            let fragment = engine
                .resolve_cluster_in_text_with_runs(family, &runs, range.clone())
                .unwrap_or_else(|| panic!("fragment resolution for {range:?}"));
            assert_eq!(fragment.render_slot(), 1);
            assert_eq!(fragment.render_face(), &fallback);
            assert_eq!(fragment.coverage(), full.coverage());
        }
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn sequence_support_is_separate_from_cmap_coverage_and_chain_order_is_deterministic() {
        let mut engine = engine_with(
            crate::test_fonts::latin(),
            [crate::test_fonts::emoji_family_no_zwj()],
        );
        let no_zwj = engine.face_slot(1).expect("no-ZWJ fallback").id().clone();
        let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}";

        let unsupported = engine
            .resolve_cluster_in_text(family, 0..family.len())
            .expect("sequence-unsupported resolution");
        assert_eq!(unsupported.render_slot(), 1);
        assert_eq!(unsupported.render_face(), &no_zwj);
        assert!(unsupported.missing_anywhere().is_empty());
        assert_eq!(
            unsupported.coverage(),
            &ClusterCoverage::SequenceUnsupported {
                face: no_zwj.clone(),
            }
        );

        assert!(engine.push_fallback(crate::test_fonts::emoji_sequences()));
        let sequences = engine.face_slot(2).expect("sequence fallback").id().clone();
        let supported = engine
            .resolve_cluster_in_text(family, 0..family.len())
            .expect("sequence-supported resolution");
        assert_fully_covered_on(&supported, 2, &sequences);
    }

    #[test]
    fn emoji_clusters_resolve_to_one_face_in_text_context() {
        let engine = engine_with(
            crate::test_fonts::latin(),
            [crate::test_fonts::emoji_sequences()],
        );
        let primary = engine.face_slot(0).expect("primary").id().clone();
        let emoji = engine.face_slot(1).expect("emoji").id().clone();
        let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}";
        let text = format!("A{family}B");
        assert_eq!(text.len(), 27);
        let a = engine.resolve_cluster_in_text(&text, 0..1).expect("A");
        assert_fully_covered_on(&a, 0, &primary);
        let middle = engine
            .resolve_cluster_in_text(&text, 1..26)
            .expect("family");
        assert_fully_covered_on(&middle, 1, &emoji);
        let b = engine.resolve_cluster_in_text(&text, 26..27).expect("B");
        assert_fully_covered_on(&b, 0, &primary);
    }

    #[test]
    fn fallback_plan_cache_invalidates_on_chain_and_context_changes() {
        let mut engine = engine_with(crate::test_fonts::latin(), []);
        let text = "A中";
        assert_eq!(text.len(), 4);
        let missing = engine
            .resolve_cluster_in_text(text, 1..4)
            .expect("missing resolution");
        assert!(matches!(
            missing.coverage(),
            ClusterCoverage::Missing { missing } if missing == &vec!['中']
        ));
        assert_eq!(
            engine.lock_fallback_plans().len(),
            1,
            "first lookup populates the bounded fallback plan cache"
        );
        let cached = engine
            .resolve_cluster_in_text(text, 1..4)
            .expect("cached missing resolution");
        assert_eq!(cached.coverage(), missing.coverage());
        assert_eq!(engine.lock_fallback_plans().len(), 1);

        assert!(engine.push_fallback(crate::test_fonts::cjk()));
        assert!(
            engine.lock_fallback_plans().is_empty(),
            "registering a face must invalidate cached plans"
        );
        let cjk = engine.face_slot(1).expect("CJK").id().clone();
        let resolved = engine
            .resolve_cluster_in_text(text, 1..4)
            .expect("fallback resolution");
        assert_fully_covered_on(&resolved, 1, &cjk);

        let new_context = FontContextIdentity::from_nonzero(77).expect("context id");
        engine
            .rebind_font_context(new_context)
            .expect("rebind context");
        let rebound = engine
            .resolve_cluster_in_text(text, 1..4)
            .expect("rebound resolution");
        assert_eq!(rebound.render_face().context(), new_context);
        assert_eq!(rebound.render_slot(), 1);
    }
}

#[cfg(test)]
mod context_engine_tests {
    use super::*;
    use crate::backend_font::{FontCatalog, FontContext, FontSelectionRequest, VariationKey};
    use y901_ui::{FontFallback, FontLanguage, FontPolicy, FontStretch};

    fn fixture_slot(context: &FontContext, bytes: Vec<u8>) -> Arc<FaceSlot> {
        Arc::new(
            FaceSlot::from_bytes(context.identity(), bytes, 0, VariationKey::empty())
                .expect("fixture face slot"),
        )
    }

    fn context_with_fixtures(
        families: &[(&str, Vec<u8>)],
        fallback: &[&str],
    ) -> (FontContext, Vec<Arc<FaceSlot>>) {
        let fallback = FontFallback::new(fallback.iter().map(|family| FontFamily::new(*family)));
        context_with_policy_and_fixtures(FontPolicy::with_fallback(fallback), families)
    }

    fn context_with_policy_and_fixtures(
        policy: FontPolicy,
        families: &[(&str, Vec<u8>)],
    ) -> (FontContext, Vec<Arc<FaceSlot>>) {
        let context = FontContext::with_policy(policy).expect("context");
        let mut builder = FontCatalog::builder(context.identity());
        let mut slots = Vec::with_capacity(families.len());
        for (family, bytes) in families {
            let slot = fixture_slot(&context, bytes.clone());
            builder
                .add_face(
                    FontFamily::new(*family),
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                    Arc::clone(&slot),
                )
                .expect("catalog face");
            slots.push(slot);
        }
        context
            .replace_catalog(builder.build())
            .expect("publish fixture catalog");
        (context, slots)
    }

    #[test]
    fn from_font_context_builds_exact_policy_chain_and_fallback_resolution() {
        let (context, slots) = context_with_fixtures(
            &[
                ("DejaVu Sans", crate::test_fonts::latin()),
                ("Noto Sans SC", crate::test_fonts::cjk()),
                ("Noto Emoji", crate::test_fonts::emoji()),
            ],
            &["DejaVu Sans", "Noto Sans SC", "Noto Emoji"],
        );
        let (cw, ch) = crate::cell_metrics_for(16.0);
        let cell = Size::new(cw, ch);
        let mut engine = MyFontEngine::from_font_context(
            &context,
            &FontFamily::new("DejaVu Sans"),
            FontWeight::NORMAL,
            FontStyle::Normal,
            16.0,
            cell,
        )
        .expect("catalog engine");

        assert_eq!(engine.font_context_identity(), context.identity());
        assert_eq!(engine.fallback_count(), 2);
        assert_eq!(engine.face_slot(0).expect("primary").id(), slots[0].id());
        assert_eq!(engine.face_slot(1).expect("CJK").id(), slots[1].id());
        assert_eq!(engine.face_slot(2).expect("emoji").id(), slots[2].id());
        assert_eq!(engine.face_for('A'), Some(0));
        assert_eq!(engine.face_for('中'), Some(1));
        assert_eq!(engine.face_for('\u{1F44D}'), Some(2));

        let cjk = engine
            .resolve_cluster("中")
            .expect("CJK cluster resolution");
        assert_eq!(cjk.render_slot(), 1);
        assert_eq!(cjk.render_face(), slots[1].id());
        let glyph = engine.glyph('中').expect("rasterize CJK fallback glyph");
        assert!(glyph.width > 0 && glyph.height > 0);
    }

    #[test]
    fn missing_requested_family_uses_first_policy_candidate_and_keeps_request_identity() {
        let (context, slots) = context_with_fixtures(
            &[
                ("Noto Sans SC", crate::test_fonts::cjk()),
                ("Noto Emoji", crate::test_fonts::emoji()),
            ],
            &["Noto Emoji", "Noto Sans SC"],
        );
        let (cw, ch) = crate::cell_metrics_for(16.0);
        let cell = Size::new(cw, ch);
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
            fallback_engine.face_slot(0).expect("primary").id(),
            slots[1].id()
        );
        assert_eq!(
            fallback_engine.face_slot(1).expect("CJK fallback").id(),
            slots[0].id()
        );
        assert_eq!(fallback_engine.face_for('中'), Some(1));

        let direct_engine = MyFontEngine::from_font_context(
            &context,
            &FontFamily::new("Noto Emoji"),
            FontWeight::NORMAL,
            FontStyle::Normal,
            16.0,
            cell,
        )
        .expect("direct engine");
        assert_eq!(
            fallback_engine.face_slot(0).expect("primary").id(),
            direct_engine.face_slot(0).expect("primary").id()
        );
        assert_ne!(
            fallback_engine.shaping_identity().request,
            direct_engine.shaping_identity().request,
            "missing requested family must remain part of shaping cache identity"
        );

        let empty_context = FontContext::new().expect("empty context");
        let error = MyFontEngine::from_font_context(
            &empty_context,
            &FontFamily::new("Missing Family"),
            FontWeight::NORMAL,
            FontStyle::Normal,
            16.0,
            cell,
        )
        .err()
        .expect("empty catalog must fail closed");
        assert!(error.contains("Missing Family"), "{error}");
    }

    #[cfg(all(feature = "shaping", target_has_atomic = "64"))]
    #[test]
    fn language_policy_reorders_fallback_chain_and_final_layout_face() {
        let language = FontLanguage::parse("zh-Hant-HK").expect("language");
        let policy = FontPolicy::with_fallback(FontFallback::new([FontFamily::new("Noto Emoji")]))
            .with_language_fallback(
                FontLanguage::parse("zh-hant").expect("zh-hant"),
                FontFallback::new([FontFamily::new("Noto Sans SC")]),
            )
            .with_language_fallback(
                FontLanguage::parse("zh").expect("zh"),
                FontFallback::new([FontFamily::new("Noto Sans TC")]),
            );
        let (context, slots) = context_with_policy_and_fixtures(
            policy,
            &[
                ("DejaVu Sans", crate::test_fonts::latin()),
                ("Noto Emoji", crate::test_fonts::emoji()),
                ("Noto Sans SC", crate::test_fonts::cjk()),
                ("Noto Sans TC", crate::test_fonts::cjk()),
            ],
        );
        let (cw, ch) = crate::cell_metrics_for(16.0);
        let cell = Size::new(cw, ch);
        let neutral_request = FontSelectionRequest::new(
            FontFamily::new("DejaVu Sans"),
            FontWeight::NORMAL,
            FontStyle::Normal,
        );
        let language_request = neutral_request.clone().with_language(Some(language));
        let neutral =
            MyFontEngine::from_font_context_with_request(&context, &neutral_request, 16.0, cell)
                .expect("neutral engine");
        let localized =
            MyFontEngine::from_font_context_with_request(&context, &language_request, 16.0, cell)
                .expect("localized engine");

        assert_eq!(neutral.fallback_count(), 1);
        assert_eq!(localized.fallback_count(), 3);
        assert_eq!(
            neutral.face_slot(0).expect("neutral primary").id(),
            slots[0].id()
        );
        assert_eq!(
            localized.face_slot(0).expect("localized primary").id(),
            slots[0].id(),
            "语言不得改变相同主 family 的 ResolvedFaceId"
        );
        assert_eq!(
            localized.face_slot(1).expect("exact language").id(),
            slots[2].id()
        );
        assert_eq!(
            localized.face_slot(2).expect("parent language").id(),
            slots[3].id()
        );
        assert_eq!(
            localized.face_slot(3).expect("global fallback").id(),
            slots[1].id()
        );

        let neutral_report = crate::text::shape_text_by_cluster_with_direction_and_resolution_at(
            "中",
            16.0,
            y901_ui::TextDirection::Auto,
            |range, _cluster| neutral.resolve_cluster_in_text("中", range),
            |face| FontEngine::shaping_face(&neutral, face),
        )
        .expect("neutral layout");
        assert_eq!(neutral_report.layout.glyphs.len(), 1);
        assert_eq!(neutral_report.layout.glyphs[0].face, 0);
        assert_eq!(neutral_report.layout.glyphs[0].glyph, 0);

        let localized_report = crate::text::shape_text_by_cluster_with_direction_and_resolution_at(
            "中",
            16.0,
            y901_ui::TextDirection::Auto,
            |range, _cluster| localized.resolve_cluster_in_text("中", range),
            |face| FontEngine::shaping_face(&localized, face),
        )
        .expect("localized layout");
        assert_eq!(localized_report.layout.glyphs.len(), 1);
        assert_eq!(localized_report.layout.glyphs[0].face, 1);
        assert_ne!(localized_report.layout.glyphs[0].glyph, 0);
    }

    #[test]
    fn request_stretch_selects_width_instance_and_changes_shaping_identity() {
        let context = FontContext::new().expect("stretch context");
        let resource = Arc::new(
            crate::backend_font::FontResourceSnapshot::from_bytes(crate::test_fonts::variable())
                .expect("variable resource"),
        );
        let normal = Arc::new(
            FaceSlot::from_resource(
                context.identity(),
                Arc::clone(&resource),
                0,
                VariationKey::new([(*b"wdth", 100.0)]),
            )
            .expect("normal width face"),
        );
        let condensed = Arc::new(
            FaceSlot::from_resource(
                context.identity(),
                Arc::clone(&resource),
                0,
                VariationKey::new([(*b"wdth", 75.0)]),
            )
            .expect("condensed width face"),
        );
        let family = FontFamily::new("Variable Width");
        let mut builder = FontCatalog::builder(context.identity());
        for slot in [&normal, &condensed] {
            builder
                .add_face(
                    family.clone(),
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                    Arc::clone(slot),
                )
                .expect("width face");
        }
        context
            .replace_catalog(builder.build())
            .expect("publish width catalog");

        let (cw, ch) = crate::cell_metrics_for(16.0);
        let cell = Size::new(cw, ch);
        let normal_request =
            FontSelectionRequest::new(family.clone(), FontWeight::NORMAL, FontStyle::Normal)
                .with_stretch(FontStretch::NORMAL);
        let condensed_request = normal_request.clone().with_stretch(FontStretch::CONDENSED);
        let normal_engine =
            MyFontEngine::from_font_context_with_request(&context, &normal_request, 16.0, cell)
                .expect("normal width engine");
        let condensed_engine =
            MyFontEngine::from_font_context_with_request(&context, &condensed_request, 16.0, cell)
                .expect("condensed width engine");

        assert_eq!(
            normal_engine.face_slot(0).expect("normal primary").id(),
            normal.id()
        );
        assert_eq!(
            condensed_engine
                .face_slot(0)
                .expect("condensed primary")
                .id(),
            condensed.id()
        );
        assert_ne!(
            normal_engine.shaping_identity().request,
            condensed_engine.shaping_identity().request,
            "request stretch must enter shaped cache identity"
        );
        assert_ne!(
            normal_engine.shaping_identity().face_set,
            condensed_engine.shaping_identity().face_set,
            "different width instances must expose different resolved face sets"
        );
    }

    #[test]
    fn request_stretch_is_isolated_even_when_resolved_face_set_is_identical() {
        let (context, slots) =
            context_with_fixtures(&[("Variable Width", crate::test_fonts::variable())], &[]);
        let (cw, ch) = crate::cell_metrics_for(16.0);
        let cell = Size::new(cw, ch);
        let engine = MyFontEngine::from_font_context(
            &context,
            &FontFamily::new("Variable Width"),
            FontWeight::NORMAL,
            FontStyle::Normal,
            16.0,
            cell,
        )
        .expect("single-face engine");
        let neutral_request = FontSelectionRequest::new(
            FontFamily::new("Variable Width"),
            FontWeight::NORMAL,
            FontStyle::Normal,
        );
        let condensed_request = neutral_request.clone().with_stretch(FontStretch::CONDENSED);
        let neutral = engine.shaping_identity_styled(&neutral_request);
        let condensed = engine.shaping_identity_styled(&condensed_request);

        assert_eq!(slots.len(), 1);
        assert_eq!(
            engine.face_slot(0).expect("primary").id(),
            slots[0].id(),
            "test must resolve both requests to the same single face"
        );
        assert_eq!(neutral.face_set, condensed.face_set);
        assert_eq!(neutral.variation, condensed.variation);
        assert_ne!(
            neutral.request, condensed.request,
            "stretch must remain in the shaped request fingerprint even without a width alternative"
        );
    }

    #[cfg(target_has_atomic = "64")]
    #[test]
    fn language_is_in_request_fingerprint_plan_and_sequence_cache_identity() {
        let (context, _slots) = context_with_fixtures(
            &[
                ("DejaVu Sans", crate::test_fonts::latin()),
                ("Noto Emoji Sequences", crate::test_fonts::emoji_sequences()),
            ],
            &["Noto Emoji Sequences"],
        );
        let (cw, ch) = crate::cell_metrics_for(16.0);
        let cell = Size::new(cw, ch);
        let english = FontLanguage::parse("en").expect("en");
        let french = FontLanguage::parse("fr").expect("fr");
        let build = |language: &FontLanguage| {
            let request = FontSelectionRequest::new(
                FontFamily::new("DejaVu Sans"),
                FontWeight::NORMAL,
                FontStyle::Normal,
            )
            .with_language(Some(language.clone()));
            MyFontEngine::from_font_context_with_request(&context, &request, 16.0, cell)
                .expect("language engine")
        };
        let en_engine = build(&english);
        let fr_engine = build(&french);

        assert_eq!(
            en_engine.shaping_identity().face_set,
            fr_engine.shaping_identity().face_set,
            "测试必须固定相同 face set"
        );
        assert_ne!(
            en_engine.shaping_identity().request,
            fr_engine.shaping_identity().request,
            "相同 face set 下语言仍必须改变 shaped cache request"
        );
        assert_eq!(
            FontEngine::shaping_face(&en_engine, 0)
                .expect("shaping face")
                .language(),
            Some("en")
        );
        assert_eq!(
            FontEngine::shaping_face(&fr_engine, 0)
                .expect("shaping face")
                .language(),
            Some("fr")
        );

        let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}";
        en_engine
            .resolve_cluster_in_text(family, 0..family.len())
            .expect("English fallback plan");
        fr_engine
            .resolve_cluster_in_text(family, 0..family.len())
            .expect("French fallback plan");
        assert!(en_engine
            .lock_fallback_plans()
            .iter()
            .all(|entry| entry.language.as_ref() == Some(&english)));
        assert!(fr_engine
            .lock_fallback_plans()
            .iter()
            .all(|entry| entry.language.as_ref() == Some(&french)));
        let sequence_keys = en_engine
            .lock_sequence_cache()
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        assert!(!sequence_keys.is_empty());
        assert!(sequence_keys
            .iter()
            .all(|key| key.language.as_ref() == Some(&english)));
    }

    #[cfg(all(feature = "shaping", target_has_atomic = "64"))]
    #[test]
    fn styled_request_switches_language_system_and_locale_glyph_exactly() {
        let (context, slots) =
            context_with_fixtures(&[("Y901 Locale Test", crate::test_fonts::locale())], &[]);
        let (cw, ch) = crate::cell_metrics_for(16.0);
        let cell = Size::new(cw, ch);
        let engine = MyFontEngine::from_font_context(
            &context,
            &FontFamily::new("Y901 Locale Test"),
            FontWeight::NORMAL,
            FontStyle::Normal,
            16.0,
            cell,
        )
        .expect("locale engine");
        assert!(engine.styled_font_selection_supported());
        assert_eq!(slots.len(), 1);

        let neutral_request = FontSelectionRequest::new(
            FontFamily::new("Y901 Locale Test"),
            FontWeight::NORMAL,
            FontStyle::Normal,
        );
        let turkish_request = neutral_request.clone().with_language(Some(
            FontLanguage::parse("tr").expect("Turkish language tag"),
        ));

        assert_eq!(
            engine
                .shaping_face_styled(&neutral_request, 0)
                .expect("neutral shaping face")
                .language(),
            None
        );
        assert_eq!(
            engine
                .shaping_face_styled(&turkish_request, 0)
                .expect("Turkish shaping face")
                .language(),
            Some("tr")
        );

        let neutral_identity = engine.shaping_identity_styled(&neutral_request);
        let turkish_identity = engine.shaping_identity_styled(&turkish_request);
        assert_eq!(
            neutral_identity.face_set, turkish_identity.face_set,
            "language must not change the resolved face set"
        );
        assert_eq!(
            neutral_identity.variation, turkish_identity.variation,
            "language must not change the variation identity"
        );
        assert_ne!(
            neutral_identity.request, turkish_identity.request,
            "language must change the shaped cache request identity"
        );

        let shaped_glyph = |request: &FontSelectionRequest| {
            let report = crate::text::shape_text_by_cluster_with_direction_and_resolution_at(
                "a",
                16.0,
                y901_ui::TextDirection::Auto,
                |range, _cluster| {
                    engine.resolve_cluster_in_text_directional_styled(
                        request,
                        "a",
                        y901_ui::TextDirection::Auto,
                        range,
                    )
                },
                |face| engine.shaping_face_styled(request, face),
            )
            .expect("styled locale shaping");
            assert_eq!(report.layout.glyphs.len(), 1);
            report.layout.glyphs[0].glyph
        };

        assert_eq!(
            shaped_glyph(&neutral_request),
            1,
            "neutral shaping must keep the cmap glyph id for a"
        );
        assert_eq!(
            shaped_glyph(&turkish_request),
            2,
            "TRK locl must replace a with b for the Turkish request"
        );
    }

    #[test]
    fn legacy_context_recovery_keeps_fixed_chain_and_fail_closed_styled_requests() {
        let (cw, ch) = crate::cell_metrics_for(16.0);
        let cell = Size::new(cw, ch);
        let mut engine = MyFontEngine::new_with_face(crate::test_fonts::latin(), 0, 16.0, cell)
            .expect("legacy engine");
        assert!(engine.push_fallback(crate::test_fonts::cjk()));
        let temporary = engine.font_context_identity();
        assert!(
            !engine.styled_font_selection_supported(),
            "legacy path startup must not fabricate a catalog snapshot"
        );
        let _ = engine.glyph('A').expect("populate legacy glyph cache");

        let context = FontContext::new().expect("recovery context");
        engine
            .rebind_font_context(context.identity())
            .expect("bind legacy recovery engine");
        assert_eq!(engine.font_context_identity(), context.identity());
        assert_ne!(engine.font_context_identity(), temporary);
        assert!(
            !engine.styled_font_selection_supported(),
            "rebind preserves identity but cannot restore an authoritative catalog"
        );
        assert!(
            engine.context_snapshot.is_none(),
            "legacy recovery must not expose a partial synthetic snapshot"
        );
        assert_eq!(engine.glyph_count(), 0, "rebind invalidates glyph cache");
        assert_eq!(engine.face_for('A'), Some(0));
        assert_eq!(engine.face_for('中'), Some(1));
        assert!(engine.face_slot(0).expect("primary").id().context() == context.identity());
        assert!(engine.face_slot(1).expect("fallback").id().context() == context.identity());

        let request = FontSelectionRequest::new(
            FontFamily::new("DejaVu Sans"),
            FontWeight::BOLD,
            FontStyle::Italic,
        );
        assert!(engine.font_selection_faces(&request).is_none());
        assert_eq!(
            engine.shaping_identity_styled(&request),
            ShapingIdentity::default()
        );
        assert!(engine.shaping_face_styled(&request, 0).is_none());
        #[cfg(feature = "shaping")]
        assert!(engine
            .resolve_cluster_in_text_directional_styled(
                &request,
                "A",
                y901_ui::TextDirection::Auto,
                0..1,
            )
            .is_none());
        assert!(
            engine.resolve_cluster_in_text("中", 0..3).is_some(),
            "fixed legacy fallback chain must remain usable"
        );
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn sequence_probe_cache_skips_oversized_cluster_keys() {
        let (context, _) =
            context_with_fixtures(&[("DejaVu Sans", crate::test_fonts::latin())], &[]);
        let (cw, ch) = crate::cell_metrics_for(16.0);
        let engine = MyFontEngine::from_font_context(
            &context,
            &FontFamily::new("DejaVu Sans"),
            FontWeight::NORMAL,
            FontStyle::Normal,
            16.0,
            Size::new(cw, ch),
        )
        .expect("catalog engine");
        let slot = engine.face_slot(0).expect("primary face");

        let oversized = "A".repeat(SEQUENCE_SUPPORT_KEY_MAX_BYTES + 1);
        assert!(
            engine.sequence_supported(slot, &oversized, None),
            "超限 cluster 仍必须返回正确探测结果"
        );
        assert!(
            engine.lock_sequence_cache().is_empty(),
            "超过单条字节预算的 cluster key 不得进入探测缓存"
        );

        let small = "A".repeat(16);
        assert!(engine.sequence_supported(slot, &small, None));
        assert_eq!(
            engine.lock_sequence_cache().len(),
            1,
            "预算内的 cluster 仍应正常缓存"
        );
    }
}

#[cfg(test)]
mod mip_guard_tests {
    use super::*;

    fn engine(atlas: u32) -> MyFontEngine {
        let (cw, ch) = crate::cell_metrics_for(15.0);
        MyFontEngine::with_atlas_size(
            crate::test_fonts::latin(),
            15.0,
            y901_ui::Size::new(cw, ch),
            atlas,
        )
        .expect("engine")
    }

    // ================= glyph_at_scale（第 2e 步）=================

    fn engine_256() -> MyFontEngine {
        engine(256)
    }

    /// 在 'A'..='Z' 里找一个墨迹密度在某侧的字形。
    ///
    /// 为什么不硬编码字符：墨迹比取决于字体与字号，硬编码会让测试在换字体后失效。
    /// 这里按实测值挑，并在找不到时报错而不是静默跳过。
    fn pick_glyph_with_ink(e: &mut MyFontEngine, below: bool) -> char {
        // 候选集要真的含稀疏字形：大写字母在 15px 下墨迹比普遍 > 0.25（实测），
        // 所以必须把小写与标点也算进来。
        let candidates: Vec<char> = ('A'..='Z')
            .chain('a'..='z')
            .chain('0'..='9')
            .chain(['.', ',', '-', 'l', 'i', 'I', '1'])
            .collect();
        for ch in candidates {
            let ink = e.glyph_ink_ratio(ch);
            if (below && ink < 0.25) || (!below && ink > 0.25) {
                return ch;
            }
        }
        panic!("找不到合适的字形（below={below}），说明墨迹比分布与预期不同");
    }

    fn atlas_coverage(e: &MyFontEngine, slot: MipSlot) -> Vec<u8> {
        let atlas = e.atlas();
        let stride = e.atlas_size() as usize * 4;
        let mut pixels = Vec::with_capacity((slot.width * slot.height) as usize);
        for y in 0..slot.height {
            for x in 0..slot.width {
                let i = (slot.atlas_y as usize + y as usize) * stride
                    + (slot.atlas_x as usize + x as usize) * 4;
                pixels.push(atlas[i]);
            }
        }
        pixels
    }

    /// **回归（数据丢失）**：图集被填满后，后续字形不能永久消失。
    ///
    /// 旧实现的问题有两层：
    /// 1. `evict_one` 用"最近 512 帧保护期"做筛选，`frame` 从 0 起算时
    ///    `cutoff == 0`，前 512 帧一个都驱不掉；
    /// 2. 就算驱掉了，`SkylinePacker` 的空洞不会回收 —— 重试 64 次必然全失败，
    ///    `insert_into_atlas` 返回 `None`，文本静默消失，还顺手删掉刚缓存的字形。
    ///
    /// 现在：驱逐会退化到"全表最冷"，驱逐无效时重打包图集再重试。
    #[test]
    fn glyphs_never_vanish_when_the_atlas_fills() {
        // 64² 极小图集：一两百个字形就会填满
        let mut e = engine(64);
        let chars: Vec<char> = ('A'..='Z')
            .chain('a'..='z')
            .chain('0'..='9')
            .chain([
                '.', ',', '-', '_', '+', '=', '/', '\\', '|', '~', '^', '*', '#', '@', '$', '%',
            ])
            .collect();
        let mut missing = Vec::new();
        for round in 0..3 {
            for ch in &chars {
                // 每轮推进帧号：让"最近使用"变化，覆盖 LRU 与保护期两条路径
                e.begin_frame();
                if e.glyph(*ch).is_none() {
                    missing.push((*ch, round));
                }
            }
        }
        assert!(
            missing.is_empty(),
            "有 {} 个字形取不到（图集 64²，三轮）：{:?}",
            missing.len(),
            &missing[..missing.len().min(8)]
        );
        // 图集仍然能用：占有率不应超过 100%
        assert!(e.occupancy() <= 1.0);
    }

    #[test]
    fn evict_clears_l0_and_mips_and_reports_exact_dirty_rects() {
        let mut e = engine_256();
        let (initial_reset, initial_dirty) = e.take_dirty();
        assert!(initial_reset, "新引擎必须从整张图集重置开始");
        assert!(initial_dirty.is_empty());
        assert_eq!(e.evicted_last_frame(), 0);

        assert!(e.glyph('A').is_some(), "A 必须可光栅化");
        assert!(e.ensure_mips('A'), "256² 图集足以生成 A 的 mip");
        let info = e.glyph('A').expect("A").clone();
        let _ = e.take_dirty();

        let l0 = MipSlot {
            atlas_x: info.atlas_x,
            atlas_y: info.atlas_y,
            width: info.width,
            height: info.height,
            bearing_x: info.bearing_x as f32,
            bearing_y: info.bearing_y as f32,
        };
        let mips: Vec<MipSlot> = info.mips.iter().flatten().copied().collect();
        assert!(!mips.is_empty(), "必须先有 mip，才能验证驱逐会清理它们");

        let slots: Vec<MipSlot> = std::iter::once(l0).chain(mips.iter().copied()).collect();
        for slot in &slots {
            assert!(
                atlas_coverage(&e, *slot).iter().any(|pixel| *pixel != 0),
                "驱逐前槽位应含可见覆盖度: {slot:?}"
            );
        }

        // `A` 刚在本帧被取过；推进一帧后才允许进入 LRU 淘汰候选。
        e.begin_frame();
        let frame_before = e.frame();
        assert!(e.evict_one(), "只有一个字形时必须能驱逐它");
        assert_eq!(e.evicted_last_frame(), 1);
        assert!(e.cache.is_empty(), "被驱逐字形必须从缓存移除");

        let (reset, dirty) = e.take_dirty();
        assert!(!reset, "字形驱逐只产生局部脏区");
        let expected: Vec<(u32, u32, u32, u32)> = slots
            .iter()
            .map(|slot| (slot.atlas_x, slot.atlas_y, slot.width, slot.height))
            .collect();
        assert_eq!(
            dirty
                .iter()
                .map(|rect| (rect.x, rect.y, rect.width, rect.height))
                .collect::<Vec<_>>(),
            expected,
            "L0 与每一级 mip 都必须按槽位精确标脏"
        );
        for slot in &slots {
            assert!(
                atlas_coverage(&e, *slot).iter().all(|pixel| *pixel == 0),
                "驱逐后 L0 与 mip 覆盖度都必须清零: {slot:?}"
            );
        }
        assert_eq!(e.frame(), frame_before);
        e.begin_frame();
        assert_eq!(e.frame(), frame_before + 1);
        assert_eq!(e.evicted_last_frame(), 0, "新帧必须重置驱逐计数");
    }

    #[test]
    fn current_frame_glyph_is_pinned_against_eviction_and_compaction() {
        let mut e = engine_256();
        e.begin_frame();
        assert!(e.glyph('A').is_some());
        let info = e.glyph('A').expect("A").clone();
        let l0 = MipSlot {
            atlas_x: info.atlas_x,
            atlas_y: info.atlas_y,
            width: info.width,
            height: info.height,
            bearing_x: info.bearing_x as f32,
            bearing_y: info.bearing_y as f32,
        };
        let pixels = atlas_coverage(&e, l0);
        assert!(pixels.iter().any(|pixel| *pixel != 0));

        assert!(
            !e.evict_one(),
            "本帧已返回的字形可能已被本帧实例引用，不能在帧内驱逐"
        );
        assert!(e.compact_atlas(), "固定槽应能在原坐标预留并完成压缩");

        let after = e.glyph('A').expect("A").clone();
        assert_eq!(
            (after.atlas_x, after.atlas_y),
            (info.atlas_x, info.atlas_y),
            "当前帧字形的 L0 坐标在压缩后必须保持不变"
        );
        assert_eq!(
            atlas_coverage(&e, l0),
            pixels,
            "当前帧字形的图集像素在压缩后必须保持不变"
        );

        e.begin_frame();
        assert!(e.evict_one(), "进入下一帧后字形应恢复为可驱逐");
        assert!(e.cache.is_empty());
    }

    #[test]
    fn compaction_pins_current_frame_l0_and_mips() {
        let mut e = engine_256();
        e.begin_frame();
        assert!(e.glyph('W').is_some(), "先放一个下一帧可移动的字形");
        let older_key = {
            let glyph_key = e.key_of('W').expect("W key");
            e.glyph_cache_key_for_glyph_key(glyph_key, 0, e.px_key())
                .expect("W cache key")
        };
        let older_before = e.cache[&older_key].clone();
        let older_pixels = atlas_coverage(
            &e,
            MipSlot {
                atlas_x: older_before.atlas_x,
                atlas_y: older_before.atlas_y,
                width: older_before.width,
                height: older_before.height,
                bearing_x: older_before.bearing_x as f32,
                bearing_y: older_before.bearing_y as f32,
            },
        );

        e.begin_frame();
        assert!(e.glyph('A').is_some());
        assert!(e.ensure_mips('A'));
        let pinned_key = {
            let glyph_key = e.key_of('A').expect("A key");
            e.glyph_cache_key_for_glyph_key(glyph_key, 0, e.px_key())
                .expect("A cache key")
        };
        let pinned_before = e.cache[&pinned_key].clone();
        let pinned_l0 = MipSlot {
            atlas_x: pinned_before.atlas_x,
            atlas_y: pinned_before.atlas_y,
            width: pinned_before.width,
            height: pinned_before.height,
            bearing_x: pinned_before.bearing_x as f32,
            bearing_y: pinned_before.bearing_y as f32,
        };
        let pinned_l0_pixels = atlas_coverage(&e, pinned_l0);
        let pinned_mips: Vec<MipSlot> = pinned_before.mips.iter().flatten().copied().collect();
        assert!(!pinned_mips.is_empty(), "测试前提：A 已有 mip 槽");
        let pinned_mip_pixels: Vec<Vec<u8>> = pinned_mips
            .iter()
            .map(|slot| atlas_coverage(&e, *slot))
            .collect();

        assert!(e.compact_atlas(), "保留当前帧固定槽的压缩必须成功");

        let pinned_after = e.cache.get(&pinned_key).expect("当前帧字形必须保留");
        assert_eq!(
            (pinned_after.atlas_x, pinned_after.atlas_y),
            (pinned_before.atlas_x, pinned_before.atlas_y),
            "当前帧 L0 坐标必须原位保留"
        );
        assert_eq!(
            pinned_after.mips, pinned_before.mips,
            "当前帧 mip 槽位必须原位保留"
        );
        assert_eq!(atlas_coverage(&e, pinned_l0), pinned_l0_pixels);
        for (slot, expected) in pinned_mips.iter().zip(&pinned_mip_pixels) {
            assert_eq!(
                &atlas_coverage(&e, *slot),
                expected,
                "当前帧 mip 像素必须原位保留: {slot:?}"
            );
        }

        let older_after = e.cache.get(&older_key).expect("未固定字形应被重打包保留");
        let older_after_slot = MipSlot {
            atlas_x: older_after.atlas_x,
            atlas_y: older_after.atlas_y,
            width: older_after.width,
            height: older_after.height,
            bearing_x: older_after.bearing_x as f32,
            bearing_y: older_after.bearing_y as f32,
        };
        assert_eq!(
            atlas_coverage(&e, older_after_slot),
            older_pixels,
            "未固定字形即使移动，像素内容也必须完整"
        );
    }

    #[test]
    fn frame_pin_covers_sized_and_shaped_glyph_paths() {
        let mut e = engine_256();
        e.begin_frame();

        let legacy_key = {
            let glyph = e.key_of('A').expect("A key");
            e.glyph_cache_key_for_glyph_key(glyph, 0, e.px_key())
                .expect("A cache key")
        };
        assert!(e.glyph('A').is_some());

        let sized_key = {
            let glyph = e.key_of('B').expect("B key");
            e.glyph_cache_key_for_glyph_key(glyph, 0, quantize_px(18.0))
                .expect("B cache key")
        };
        assert!(e.glyph_at_size('B', 18.0).is_some());

        let shaped_key = {
            let glyph = e.key_of('C').expect("C key");
            e.glyph_cache_key_for_glyph_key(glyph, 0, e.px_key())
                .expect("C cache key")
        };
        let shaped_glyph = e.key_of('C').expect("C glyph key");
        assert!(e.glyph_keyed(shaped_glyph, 0).is_some());

        let before = [legacy_key.clone(), sized_key.clone(), shaped_key.clone()].map(|key| {
            let glyph = &e.cache[&key];
            (glyph.atlas_x, glyph.atlas_y)
        });

        assert!(!e.evict_one(), "三条字形访问路径都应进入当前帧 pin 集");
        assert!(e.compact_atlas(), "固定槽应能原位保留");
        for (key, expected) in [legacy_key, sized_key, shaped_key].into_iter().zip(before) {
            let glyph = e.cache.get(&key).expect("字形必须仍被缓存");
            assert_eq!(
                (glyph.atlas_x, glyph.atlas_y),
                expected,
                "当前帧字形坐标必须保持不变: {key:?}"
            );
        }
    }

    #[test]
    fn clear_atlas_invalidates_all_glyphs_and_consumes_reset_once() {
        let mut e = engine_256();
        assert!(e.take_dirty().0, "新引擎初始 reset 必须可消费");
        let (reset, dirty) = e.take_dirty();
        assert!(!reset);
        assert!(dirty.is_empty());

        assert!(e.glyph('A').is_some());
        assert!(!e.cache.is_empty());
        e.clear_atlas();
        assert!(e.cache.is_empty(), "清空图集必须同时废弃字形缓存");
        assert!(e.atlas().iter().all(|byte| *byte == 0));
        assert_eq!(e.occupancy(), 0.0);

        let (reset, dirty) = e.take_dirty();
        assert!(reset);
        assert!(
            dirty.is_empty(),
            "全量 reset 已覆盖旧增量，不应再携带过时局部脏区"
        );
        let (reset, dirty) = e.take_dirty();
        assert!(!reset, "reset 是消耗式状态，只能交付一次");
        assert!(dirty.is_empty());

        let info = e.glyph('A').expect("清空后必须能重新取得字形").clone();
        let (reset, dirty) = e.take_dirty();
        assert!(!reset);
        assert_eq!(dirty.len(), 1);
        assert_eq!(
            (dirty[0].x, dirty[0].y, dirty[0].width, dirty[0].height),
            (info.atlas_x, info.atlas_y, info.width, info.height),
            "重新光栅化必须报告新字形槽位的精确脏区"
        );
    }

    #[test]
    fn scale_1_0_returns_l0_without_mips() {
        let mut e = engine_256();
        let sel = e.glyph_at_scale('A', 1.0).expect("A");
        assert_eq!(sel.level, 0, "scale = 1 应选 L0");
        assert_eq!(
            sel.slot.atlas_x, sel.glyph.atlas_x,
            "L0 的 slot 就是字形自身的图集位置"
        );
        assert!(sel.glyph.mips[0].is_none(), "scale = 1 不应生成 mip");
    }

    #[test]
    fn scale_0_75_returns_l0() {
        let mut e = engine_256();
        let sel = e.glyph_at_scale('A', 0.75).expect("A");
        assert_eq!(
            sel.level, 0,
            "0.75 的 LOD 应为 0（floor(log2(1/0.75)) = 0）"
        );
        assert!(sel.glyph.mips[0].is_none(), "L0 时不会生成 mip");
    }

    #[test]
    fn scale_0_5_returns_l1_for_sparse_glyph() {
        let mut e = engine_256();
        let ch = pick_glyph_with_ink(&mut e, true);
        let ink = e.glyph_ink_ratio(ch);
        assert!(ink < 0.25, "sparse glyph ink {ink}");
        let sel = e.glyph_at_scale(ch, 0.5).expect("glyph");
        assert_eq!(sel.level, 1, "稀疏字形在 0.5 下应选 L1");
        assert!(sel.slot.width < sel.glyph.width, "L1 应比 L0 窄");
        assert!(
            sel.glyph.mips[1].is_none(),
            "0.5 只需要 L1，不应顺带生成 L2"
        );
    }

    #[test]
    fn scale_0_5_returns_l2_for_dense_glyph() {
        let mut e = engine_256();
        let ch = pick_glyph_with_ink(&mut e, false);
        let ink = e.glyph_ink_ratio(ch);
        assert!(ink > 0.25, "dense glyph ink {ink}");
        let sel = e.glyph_at_scale(ch, 0.5).expect("glyph");
        // 密字形：level_for(0.5, >0.25) = 2 → 应取 L2（假如 L2 因占用率被跳过，则退到 L1 并如实报告）
        assert!(sel.level >= 1, "密字形应选更粗的级，实际 {}", sel.level);
        assert!(sel.slot.width < sel.glyph.width, "所选级应比 L0 窄");
    }

    #[test]
    fn scale_0_25_returns_l2() {
        let mut e = engine_256();
        let sel = e.glyph_at_scale('A', 0.25).expect("A");
        assert_eq!(sel.level, 2, "0.25 的 LOD 应为 2");
        assert!(sel.slot.width < sel.glyph.width, "L2 应比 L0 窄");
    }

    #[test]
    fn scale_nan_returns_l0_without_panic() {
        let mut e = engine_256();
        let sel = e.glyph_at_scale('A', f32::NAN).expect("A");
        assert_eq!(sel.level, 0, "NaN 应按不缩放处理");
        assert!(sel.glyph.mips[0].is_none(), "NaN 不应生成 mip");
    }

    #[test]
    fn glyph_after_glyph_at_scale_is_unchanged() {
        let mut e = engine_256();
        let before = e.glyph('A').expect("A").clone();
        let _ = e.glyph_at_scale('A', 0.5);
        let after = e.glyph('A').expect("A").clone();
        assert_eq!(
            (before.width, before.height, before.atlas_x, before.atlas_y),
            (after.width, after.height, after.atlas_x, after.atlas_y),
            "mip 生成不得改动 L0 的尺寸与图集位置"
        );
        assert_eq!(before.advance, after.advance, "advance 不应变");
        assert_eq!(before.ink, after.ink, "ink 不应变");
        assert!(after.mips[0].is_some(), "此时 mip 已生成");
    }

    #[test]
    fn fallback_mip_uses_keyed_face_glyph_not_the_character() {
        let mut e = engine_256();
        let fallback = crate::test_fonts::latin();
        assert!(e.push_fallback(fallback.clone()), "回退面应可注册");

        let ch = 'A';
        let keyed_gid = super::super::glyph_id_of(&fallback, 'B').expect("B") as u32;
        e.key_cache.insert(ch, Some(GlyphKey::new(1, keyed_gid)));

        let (level, slot, l0_width) = {
            let sel = e.glyph_at_scale(ch, 0.5).expect("回退字形");
            (sel.level, sel.slot, sel.glyph.width)
        };
        assert!(level > 0, "回退字形缩小后应生成 mip，实际仍为 L0");
        assert!(slot.width < l0_width, "mip 应比 L0 窄");

        let px = e.size / 2.0f32.powi(level as i32);
        let expected = super::super::rasterize_gid_phased(
            &fallback,
            u16::try_from(keyed_gid).expect("glyph id fits"),
            px,
            0,
        )
        .expect("回退 face 的目标字形应可光栅化");
        assert_eq!(
            (slot.width, slot.height),
            (expected.width, expected.height),
            "mip 尺寸必须来自 GlyphKey 指定的回退字形"
        );

        let actual = atlas_coverage(&e, slot);
        assert_eq!(
            actual, expected.coverage,
            "mip 像素必须由 face=1、glyph id 对应的字形生成"
        );
        let primary_char =
            super::super::rasterize_glyph_phased(e.font_data().expect("primary face"), ch, px, 0)
                .expect("主字体的字符字形应可光栅化");
        assert_ne!(
            actual, primary_char.coverage,
            "不得用主字体按 char 重新光栅化回退字形的 mip"
        );
    }

    #[test]
    fn l2_is_skipped_when_the_atlas_is_nearly_full() {
        let mut e = engine(256);
        let _ = e.glyph('A').expect("A");
        e.force_occupancy_for_test(0.85);
        assert!(e.ensure_mips('A'));
        let g = e.glyph('A').expect("A");
        assert!(g.mips[0].is_some(), "占用率高时 L1 仍应生成");
        assert!(
            g.mips[1].is_none(),
            "占用率 > 0.8 时应跳过 L2，实际 {:?}",
            g.mips[1]
        );
    }

    #[test]
    fn l1_and_l2_are_both_generated_at_half_occupancy() {
        let mut e = engine(256);
        let _ = e.glyph('B').expect("B");
        e.force_occupancy_for_test(0.5);
        assert!(e.ensure_mips('B'));
        let g = e.glyph('B').expect("B").clone();
        assert!(g.mips[0].is_some(), "L1 应生成");
        assert!(g.mips[1].is_some(), "占用率 0.5 时 L2 也应生成");
    }

    #[test]
    fn glyph_key_cache_resets_at_capacity_instead_of_growing() {
        let mut e = engine_256();
        for offset in 0..KEY_CACHE_CAPACITY {
            let ch = char::from_u32(0xE000 + offset as u32).expect("private-use char");
            e.key_cache.insert(ch, None);
        }
        assert_eq!(e.key_cache.len(), KEY_CACHE_CAPACITY);

        let key = e.key_of('A').expect("A 应有字形");
        assert_eq!(key.face, 0);
        assert_ne!(key.glyph, 0);
        assert_eq!(
            e.key_cache.len(),
            1,
            "到达高水位后应整体清空并只保留本次解析结果"
        );
        assert_eq!(e.key_cache.get(&'A'), Some(&Some(key)));
    }

    #[test]
    fn glyph_cache_capacity_rejects_new_glyph_when_all_entries_are_frame_pinned() {
        let mut e = engine_256();
        let face = e.face_slot(0).expect("primary face").id().clone();
        let frame = e.frame;
        for index in 0..GLYPH_CACHE_MAX_ENTRIES {
            e.cache.insert(
                GlyphCacheKey {
                    face: face.clone(),
                    glyph: 1000 + index as u32,
                    phase: 0,
                    px: 16,
                },
                GlyphInfo {
                    width: 1,
                    height: 1,
                    bearing_x: 0,
                    bearing_y: 0,
                    advance: 1.0,
                    atlas_x: 0,
                    atlas_y: 0,
                    last_used: frame,
                    ink: 0.0,
                    mips: [None; 3],
                },
            );
        }
        let bitmap = GlyphBitmap {
            width: 1,
            height: 1,
            bearing_x: 0,
            bearing_y: 1,
            advance: 1.0,
            coverage: vec![255],
        };

        assert!(
            e.insert_into_atlas(&bitmap, 16.0).is_none(),
            "容量满且当前帧全部 pinned 时不得越过 16,384 条上限"
        );
        assert_eq!(e.cache.len(), GLYPH_CACHE_MAX_ENTRIES);

        let stale_key = GlyphCacheKey {
            face,
            glyph: 1000,
            phase: 0,
            px: 16,
        };
        let stale_frame = if frame == 0 { 1 } else { frame - 1 };
        e.cache
            .get_mut(&stale_key)
            .expect("测试构造的条目")
            .last_used = stale_frame;
        assert!(e.insert_into_atlas(&bitmap, 16.0).is_some());
        assert_eq!(
            e.cache.len(),
            GLYPH_CACHE_MAX_ENTRIES - 1,
            "驱逐一个旧条目后缓存回到上限之下"
        );
        assert!(
            !e.cache.contains_key(&stale_key),
            "非当前帧的最旧条目应被淘汰"
        );
    }
}

#[cfg(test)]
mod resource_release_tests {
    use super::*;

    #[test]
    fn release_resources_drops_font_atlas_and_caches_idempotently() {
        let (cw, ch) = crate::cell_metrics_for(15.0);
        let mut e = MyFontEngine::with_atlas_size(
            crate::test_fonts::latin(),
            15.0,
            y901_ui::Size::new(cw, ch),
            256,
        )
        .expect("engine");
        assert!(e.push_fallback(crate::test_fonts::cjk()));
        let _ = e.glyph('A').expect("A");
        assert!(!e.atlas().is_empty());
        assert!(e.font_data().is_some());
        assert!(e.font_data_for(0).is_some());
        assert!(e.glyph_count() > 0);

        e.release_resources();

        assert!(e.atlas().is_empty());
        assert_eq!(e.atlas_size(), 0);
        assert_eq!(e.glyph_count(), 0);
        assert!(e.font_data().is_none());
        assert!(e.font_data_for(0).is_none());
        assert!(e.glyph('A').is_none());
        assert_eq!(e.pending_dirty_len(), 0);
        let (reset, dirty) = e.take_dirty();
        assert!(!reset);
        assert!(dirty.is_empty());

        e.release_resources();
        assert!(e.atlas().is_empty());
        assert_eq!(e.atlas_size(), 0);
        assert!(e.glyph('A').is_none());
    }
}

#[cfg(test)]
mod ttc_hint_tests {
    use super::*;

    /// ttcf 头能被认出；真 TTF/OTF 不会被误判；不足 4 字节不越界。
    #[test]
    fn ttcf_magic_is_recognised_without_false_positives() {
        assert!(is_ttc(b"ttcf"));
        assert!(is_ttc(b"ttcf\x00\x01\x00\x00"));
        assert!(!is_ttc(&[0x00, 0x01, 0x00, 0x00]));
        assert!(!is_ttc(b"OTTO"));
        assert!(!is_ttc(b"ttc"));
        assert!(!is_ttc(&[]));
    }

    /// **关键回归：真字体仍然能构造**。
    ///
    /// 曾经在 `new()` 里预先拒绝 `ttcf`，结果把能用的字体也挡在外面，
    /// `hash-gate` 的帧哈希因此变掉。这条用**真字体**钉住"不得预拒。
    #[test]
    fn real_font_still_constructs() {
        let data = crate::test_fonts::latin();
        let cell = crate::cell_metrics_for(15.0);
        let engine = MyFontEngine::new(data, 15.0, Size::new(cell.0, cell.1));
        assert!(engine.is_ok(), "真字体必须能构造：{:?}", engine.err());
    }

    /// 伪造 ttcf + 垃圾体：解析失败时错误必须带 TTC 提示与可执行建议。
    #[test]
    fn ttc_parse_failure_carries_actionable_hint() {
        let mut data = b"ttcf".to_vec();
        data.extend_from_slice(&[0u8; 64]); // 不是合法字体 ⇒ 解析必失败
        let err = MyFontEngine::new(data, 16.0, Size::new(8.0, 16.0))
            .err()
            .expect("应当失败");
        assert!(err.contains("TTC"), "错误应提到 TTC，实际: {err}");
        assert!(
            err.contains("TTF") && err.contains("OTF"),
            "错误应告知导出单个 TTF/OTF，实际: {err}"
        );
    }
}
