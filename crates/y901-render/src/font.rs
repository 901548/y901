//! 字形引擎的**平台无关**部分：trait 与数据结构。
//!
//! 具体实现分居各处：
//! - `MyFontEngine`（自研 TTF）在本 crate 的 [`crate::font_engine`]；
//! - `TextEngine`（DirectWrite）在 `y901-backend-win32`（它依赖 windows-sys）。

use std::sync::Arc;

use crate::backend_font::{
    FaceSlot, FaceSlotError, FontContextIdentity, FontSelectionRequest, ResolvedFaceId,
};

/// 参与 shaped-text cache 的引擎侧身份。
///
/// 这是 `#[doc(hidden)]` 的内部集成值，不是公开稳定 API。字段全为稳定指纹，
/// 由具体引擎在字体链、请求轴或 variation 变化时改变；legacy 引擎返回全零，
/// 继续只依赖 `FontGeneration` 的兼容行为。
///
/// **script 与 features 没有独立身份字段**：
/// - 当前 shaping 的 script 在每个 run 内由 `text` 与基础 `direction` 推导并传给
///   [`crate::text::ShapeContext`]；两者都已在 shaped cache key 中，因此实际
///   script 变化必然改变 key；
/// - 当前 shaping 调用固定传入空 feature 列表（`rustybuzz::shape(&face, &[], _)`），
///   不存在 feature 请求维度。
///
/// 未来若支持调用级 script 覆盖或 feature 覆盖，必须把对应输入加入本结构或
/// cache key；不得只在注释里声称已支持。
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ShapingIdentity {
    /// 有序 face-set 指纹（face identity、顺序、fallback chain order）。
    pub face_set: u64,
    /// family / weight / style 请求指纹。
    pub request: u64,
    /// variation identity 指纹。
    pub variation: u64,
}

/// 一个 grapheme cluster 的覆盖结论。
///
/// 覆盖结论和“缺字时用哪个 face 渲染”是两件事：`FullyCovered` 只表示所有
/// 需要 cmap 的标量都有非零直映射；`SequenceUnsupported` 则表示单标量看似完整，
/// 但序列级 shaping 仍未被证明支持。
#[doc(hidden)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClusterCoverage {
    /// 单一字体面完整覆盖该 cluster 的所有必需标量。
    FullyCovered {
        /// 完整覆盖该 cluster 的精确字体 face。
        face: ResolvedFaceId,
    },
    /// 仅找到可覆盖 cluster 中部分必需标量的字体面。
    PartiallyCovered {
        /// 被选中的部分覆盖 face。
        face: ResolvedFaceId,
        /// 该 face 仍缺少的可见标量。
        missing: Vec<char>,
    },
    /// 没有 face 覆盖该 cluster 的基字，或没有整体可用的 cmap 覆盖。
    Missing {
        /// 该 cluster 中缺少有效映射的可见标量。
        missing: Vec<char>,
    },
    /// 单标量都有映射，但完整序列的 shaping 语义尚未被证明支持。
    SequenceUnsupported {
        /// 实际尝试 shaping 的字体 face。
        face: ResolvedFaceId,
    },
    /// 当前无法保证切换字体后仍保持复杂文字的完整 shaping 上下文。
    ContextUnsafe {
        /// 不能安全切换的具体原因。
        reason: ContextUnsafeReason,
    },
}

/// [`ClusterCoverage::ContextUnsafe`] 的结构化原因。
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextUnsafeReason {
    /// 复杂文字 run 需要连续 shaping 上下文，不能在此处切面。
    ComplexScriptContext,
}

/// 引擎对一个 grapheme cluster 的完整解析结果。
///
/// 它同时保留覆盖结论和独立的缺字渲染面选择，避免调用方把“能画一个
/// `.notdef`”误认为“字体完整覆盖”。所有成功和渲染身份均为精确
/// [`ResolvedFaceId`]，不使用 fallback slot 代替。
#[doc(hidden)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClusterResolution {
    coverage: ClusterCoverage,
    primary_face: ResolvedFaceId,
    candidate_faces: Vec<ResolvedFaceId>,
    render_slot: u16,
    render_face: ResolvedFaceId,
    missing_anywhere: Vec<char>,
}

impl ClusterResolution {
    /// 构造解析结果；仅供渲染器与后端集成层使用。
    pub fn new(
        coverage: ClusterCoverage,
        primary_face: ResolvedFaceId,
        candidate_faces: Vec<ResolvedFaceId>,
        render_slot: u16,
        render_face: ResolvedFaceId,
        missing_anywhere: Vec<char>,
    ) -> Self {
        Self {
            coverage,
            primary_face,
            candidate_faces,
            render_slot,
            render_face,
            missing_anywhere,
        }
    }

    /// 覆盖结论。
    pub fn coverage(&self) -> &ClusterCoverage {
        &self.coverage
    }

    /// 主字体面的精确身份。
    pub fn primary_face(&self) -> &ResolvedFaceId {
        &self.primary_face
    }

    /// 参与候选判定的字体面身份（按字体链顺序）。
    pub fn candidate_faces(&self) -> &[ResolvedFaceId] {
        &self.candidate_faces
    }

    /// 缺字渲染使用的 fallback slot。
    pub fn render_slot(&self) -> u16 {
        self.render_slot
    }

    /// 缺字渲染使用的精确字体 face。
    pub fn render_face(&self) -> &ResolvedFaceId {
        &self.render_face
    }

    /// 在任何候选 face 中都没有有效 cmap 映射的标量。
    pub fn missing_anywhere(&self) -> &[char] {
        &self.missing_anywhere
    }

    /// 估算解析结果及其候选/缺字容器保留的字节数。
    ///
    /// 计入容量与变体轴数组，不包含共享字体资源字节或分配器元数据；
    /// 该值供 fallback plan 缓存预算使用，不是进程 RSS 的精确测量。
    #[doc(hidden)]
    pub fn retained_bytes(&self) -> usize {
        let variation_bytes = |face: &ResolvedFaceId| {
            face.variation()
                .len()
                .saturating_mul(std::mem::size_of::<(u32, u32)>())
        };
        let mut bytes = std::mem::size_of::<Self>()
            .saturating_add(
                self.candidate_faces
                    .capacity()
                    .saturating_mul(std::mem::size_of::<ResolvedFaceId>()),
            )
            .saturating_add(
                self.missing_anywhere
                    .capacity()
                    .saturating_mul(std::mem::size_of::<char>()),
            )
            .saturating_add(variation_bytes(&self.primary_face))
            .saturating_add(variation_bytes(&self.render_face));
        for face in &self.candidate_faces {
            bytes = bytes.saturating_add(variation_bytes(face));
        }
        match &self.coverage {
            ClusterCoverage::FullyCovered { face }
            | ClusterCoverage::SequenceUnsupported { face } => {
                bytes = bytes.saturating_add(variation_bytes(face));
            }
            ClusterCoverage::PartiallyCovered { face, missing } => {
                bytes = bytes.saturating_add(variation_bytes(face)).saturating_add(
                    missing
                        .capacity()
                        .saturating_mul(std::mem::size_of::<char>()),
                );
            }
            ClusterCoverage::Missing { missing } => {
                bytes = bytes.saturating_add(
                    missing
                        .capacity()
                        .saturating_mul(std::mem::size_of::<char>()),
                );
            }
            ClusterCoverage::ContextUnsafe { .. } => {}
        }
        bytes
    }
}

/// 图集脏矩形：告诉后端这一块像素变了，需要重新上传。
pub struct DirtyRect {
    /// 矩形左上角 X（图集像素）。
    pub x: u32,
    /// 矩形左上角 Y（图集像素）。
    pub y: u32,
    /// 墨迹宽度（像素）。
    pub width: u32,
    /// 墨迹高度（像素）。
    pub height: u32,
}

/// 一级 mip 在**图集里的位置**。
///
/// 为什么不直接存 [`crate::mip::MipLevel`]：那会把覆盖率像素复制一份进 `GlyphInfo`，
/// 与"图集是唯一存储"的设计冲突（内存直接翻倍）。mip 的像素住在图集里，
/// `GlyphInfo` 只记坐标。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MipSlot {
    /// 图集内 X（左上角）。
    pub atlas_x: u32,
    /// 图集内 Y（左上角）。
    pub atlas_y: u32,
    /// 墨迹宽度（像素）。
    pub width: u32,
    /// 墨迹高度（像素）。
    pub height: u32,
    /// **该级自己**的 bearing_x（在该级字号下光栅化得到）。
    ///
    /// 不能用 L0 的 bearing 乘缩放：每级都是在自己字号下重新光栅化的，
    /// 边界取整与载距略微不同，算出的 bearing 相差 0.5~1px。
    pub bearing_x: f32,
    /// 该级自己的 bearing_y。
    pub bearing_y: f32,
}

impl MipSlot {
    /// 是否为空槽（未生成）。
    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }
}

/// 按缩放比选好的一级字形（**纯值**，可跨借用边界返回）。
///
/// 为什么不是 `MipSelection<'_>`：`FontEngine` 是 trait object，
/// 返回带生命周期的引用会把借用关系带进 trait，`Box<dyn FontEngine>` 侧很难用。
///
/// **`w`/`h` 是 L0 的尺寸，不是所选级的位图尺寸。** 这一点必须写清：
/// 布局（摆放、换行、光标）永远按原字号算；绘制时把**整个 slot** 拉伸到 `(w*s, h*s)`
/// 即可，采样倍率由 `w / slot.width` 隐式决定。
/// 若把 `w` 定义成所选级的宽度，调用方再乘 `scale` 就会把字画成 `1/2^level` 大小。
#[derive(Clone, Copy, Debug)]
pub struct ScaledGlyph {
    /// 实际用到的级：0 = L0，1 = 1/2，2 = 1/4。
    pub level: usize,
    /// 该级在图集里的区域（可能比 L0 小）。
    pub slot: MipSlot,
    /// **L0** 墨迹宽度（布局与绘制目标尺寸都用它）。
    pub w: u32,
    /// **L0** 墨迹高度。
    pub h: u32,
    /// 原字号的 advance。**调用方布局时必须自己乘 `scale`**（`pen_x += advance * scale`）。
    ///
    /// 为什么不预乘：advance 是字形的**固有属性**，`scale` 是调用方的**变换**，
    /// 两者混在一起会让"这个值代表什么"变得不可推断。但布局时若不乘，缩放后字距会是原尺寸。
    pub advance: f32,
}

#[derive(Clone, Debug)]
/// 一个已光栅化字形的度量与图集位置。
/// 为什么带 `bearing`：字形墨迹不一定从原点开始，绘制时要按 bearing 偏移，
/// 否则字符间距会忽大忽小。
pub struct GlyphInfo {
    /// 墨迹宽度（像素）。
    pub width: u32,
    /// 墨迹高度（像素）。
    pub height: u32,
    /// 相对基线原点（pen position）的墨迹偏移。
    pub bearing_x: i32,
    /// 位图底边相对基线的 y 偏移，统一使用 y-up 语义（基线处为 0，上方为正，下伸为负）。
    /// 位图顶部的屏幕坐标为 `baseline - bearing_y - height`。
    pub bearing_y: i32,
    /// 前进量（像素）；等宽网格里用于居中补偿。
    pub advance: f32,
    /// 图集内像素坐标。
    pub atlas_x: u32,
    /// 图集内 Y 坐标。
    pub atlas_y: u32,
    /// 最近一次使用帧（LRU）。
    pub last_used: u64,
    /// 墨迹密度：墨迹像素数 / 字身框面积（`size²`）。
    ///
    /// 为什么分母是字身框而不是包围盒：包围盒紧贴墨迹，
    /// 连一个句点的覆盖率都有 ~0.5，会让"密字多降一级"几乎恒为真。
    /// 为什么缓存而不每次算：算一次要遍历整块位图，而渲染每帧都要用它。
    pub ink: f32,
    /// mip 链：`mips[0]` = 1/2 尺寸，`mips[1]` = 1/4，`mips[2]` = 1/8。
    ///
    /// 只对**缩小方向**生成；`None` 表示该级还没生成或生成失败，
    /// 选择器会回退到最近的可用级（最终回退到 L0）。
    pub mips: [Option<MipSlot>; 3],
}

impl GlyphInfo {
    /// 是否为空字形（空格等无墨迹字符）。空字形不该写图集，也不该画。
    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// 取第 `level` 级的图集位置；**缺级时向上回退到最近的可用级**，
    /// 最终回退到 L0（即 `None` = 用 L0 字段）。
    ///
    /// 为什么要回退而不是返回 `None`：缺级是**正常状态**（懒生成没触发、
    /// 或图集过满被保护跳过 L2），此时用更细的级只是"多采样一点"，
    /// 而返回 `None` 会让调用方误以为"字形不存在"。
    pub fn mip_at(&self, level: usize) -> Option<MipSlot> {
        if level == 0 {
            return None;
        }
        for l in (1..=level.min(3)).rev() {
            if let Some(slot) = self.mips.get(l - 1).copied().flatten() {
                if !slot.is_empty() {
                    return Some(slot);
                }
            }
        }
        None
    }
}

/// 一个字符在字体链中的覆盖情况。
///
/// 与 [`FontEngine::face_for`] 的区别：`face_for` 只回答“哪个面能画”，
/// 本枚举进一步区分“直接覆盖”和“只有缺字替身可用”，并把完全缺字显式暴露出来。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlyphCoverage {
    /// 字体面直接包含该字符。
    Present,
    /// 字体面没有该字符，但其替身字符有字形（例如 U+2212 → `-`）。
    Substituted {
        /// 实际用于出图的替身字符。
        replacement: char,
    },
    /// 整条字体链都没有该字符，也没有可用替身。
    Missing,
}

/// [`FontEngine::coverage_report`] 的一项：字符及其非直接覆盖情况。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlyphCoverageEntry {
    /// 被查询的字符。
    pub ch: char,
    /// 该字符的覆盖情况（报告只收 [`GlyphCoverage::Present`] 以外的项）。
    pub coverage: GlyphCoverage,
}

/// 字形引擎的统一接口。
///
/// 为什么要这个 trait：两个后端（D3D11 / 纯 CPU）都只需这 9 个能力。
/// 把它们抽出来之后，`TextEngine`（DirectWrite）与 [`MyFontEngine`](crate::MyFontEngine)（自研）
/// 可以**互相替换**，而 `y901-widgets` / `y901-ui` 一行不改。
///
/// 【硬约束】图集像素格式与脏区协议必须一致：
/// RGBA、`rgb` = 覆盖度、`a` = 255；`take_dirty` 的 `reset` 是消耗式。
pub trait FontEngine {
    /// 取字形（可能会现场光栅化并写图集）。
    fn glyph(&mut self, ch: char) -> Option<&GlyphInfo>;
    /// 字符占用的格数。
    /// **字符推进宽度**（像素）。
    ///
    /// 默认实现 = **格宽 × 格数**，即框架一贯的字库布局行为；
    /// 桌面与 GPU 路径因此逐像素不变。
    /// 比例字体需要真实 advance 时，由实现者覆盖（参见 `MyFontEngine`）。
    /// **引擎创建时的基准字号**（像素）。
    ///
    /// 用于"文本带有显式字号时用那个，否则用基准字号"
    /// 的场合拿到与光栅化一致的 px。
    fn size_px(&self) -> f32 {
        16.0
    }

    /// **字符推进宽度**（像素）。
    ///
    /// 默认实现 = **格宽 × 格数**，即框架一贯的格子布局行为；
    /// 桌面与 GPU 路径因此逐像素不变。比例字体需要真实
    /// advance 时，由实现者覆盖（参见 `MyFontEngine`）。
    fn advance(&self, ch: char, px: f32) -> f32 {
        let cell_w = crate::font::cell_metrics_for(px.max(1.0)).0;
        self.cell_span(ch) as f32 * cell_w
    }

    /// 字符占用的**格数**（CJK = 2，ASCII = 1）。
    ///
    /// 格宽布局的根源；比例字体的真实字宽请用 `advance()`。
    fn cell_span(&self, ch: char) -> u32;
    /// 图集像素（RGBA）。
    fn atlas(&self) -> &[u8];
    /// 图集边长。
    fn atlas_size(&self) -> u32;
    /// **按字形键取字形**（shaping 路径）。
    ///
    /// 默认 `None` = 该实现不支持按字形 id 取（调用方会自动退回逐字符路径）。
    fn glyph_keyed(
        &mut self,
        _key: crate::text::GlyphKey,
        _phase: u8,
    ) -> Option<&crate::font::GlyphInfo> {
        None
    }
    /// **shaped 文本的推进宽度**（像素）：复杂脚本必须按 shaping 结果量，不能按格数。
    ///
    /// 为什么必须与绘制同源：`draw_text` 对复杂脚本走 shaped 路径，实际推进是
    /// shaping 给出的 advance 之和；而 `measure_text` 若仍按"字符数 × 格宽"算，
    /// **量出来的宽度与画出来的宽度不一致** —— 表现为标签被裁、留白，
    /// 折行按错误的宽度断句。
    ///
    /// 默认 `None` = 该实现不做 shaping（调用方退回逐字符度量，行为不变）。
    fn shaped_width(&self, _text: &str, _px: f32) -> Option<f32> {
        None
    }

    /// **覆盖该字符的第一个字体面**（0 = 主字体，>0 = 回退链）。
    ///
    /// 默认 `Some(0)` = 只有主字体：不支持回退的实现据此永远走主字体。
    fn face_for(&self, _ch: char) -> Option<u16> {
        Some(0)
    }

    /// **覆盖整个 grapheme cluster 的第一个字体面**。
    ///
    /// 默认实现保持第三方兼容：只看簇首字符的 [`Self::face_for`]。
    /// 能真正判断“同一簇的所有可见字符是否都由同一个面覆盖”的实现（例如
    /// [`crate::MyFontEngine`]）应覆盖本方法；否则组合记号/VS/ZWJ 与基字可能
    /// 被不同面切进不同 run。
    fn face_for_cluster(&self, cluster: &str) -> Option<u16> {
        cluster.chars().next().and_then(|ch| self.face_for(ch))
    }

    /// 解析完整 grapheme cluster 的覆盖结论与确定性缺字渲染面。
    ///
    /// 默认 `None` 表示旧引擎没有新 Typography 的精确 face 身份；新引擎必须
    /// 覆盖本方法，让生产 shaped 路径区分完整覆盖、部分覆盖和 `.notdef` 渲染。
    #[doc(hidden)]
    fn resolve_cluster(&self, _cluster: &str) -> Option<ClusterResolution> {
        None
    }

    /// 在完整文本上下文中解析一个 grapheme cluster 的覆盖与 fallback 选择。
    ///
    /// 默认实现只转发单簇 [`Self::resolve_cluster`]，保持旧引擎兼容。支持
    /// Arabic joining / Indic 保守上下文与 fallback 缓存的引擎（例如
    /// [`crate::MyFontEngine`]）应覆盖本方法，并把 `range` 解释为 `text` 中
    /// 的 UTF-8 字节范围。
    #[doc(hidden)]
    fn resolve_cluster_in_text(
        &self,
        text: &str,
        range: std::ops::Range<usize>,
    ) -> Option<ClusterResolution> {
        text.get(range)
            .and_then(|cluster| self.resolve_cluster(cluster))
    }

    /// 在调用方已经解析好的视觉 run 集合上下文中解析 grapheme cluster。
    ///
    /// `runs` 中的字节区间必须相对于 `text`，且与 shaping 层实际使用的
    /// visual runs 完全一致。默认实现忽略 runs，保持 legacy 引擎兼容。
    #[cfg(feature = "shaping")]
    #[doc(hidden)]
    fn resolve_cluster_in_text_with_runs(
        &self,
        text: &str,
        _runs: &[crate::text::ShapingRun],
        range: std::ops::Range<usize>,
    ) -> Option<ClusterResolution> {
        self.resolve_cluster_in_text(text, range)
    }

    /// 按显式基础方向（而不是 `Auto`）推导 Bidi visual runs 后解析 cluster。
    ///
    /// 默认实现忽略方向，保持 legacy 引擎兼容。
    #[cfg(feature = "shaping")]
    #[doc(hidden)]
    fn resolve_cluster_in_text_directional(
        &self,
        text: &str,
        _direction: y901_ui::TextDirection,
        range: std::ops::Range<usize>,
    ) -> Option<ClusterResolution> {
        self.resolve_cluster_in_text(text, range)
    }

    /// **显式 collection face index**（与 [`crate::text::GlyphKey::face`] 的
    /// fallback slot 语义不同）。
    ///
    /// 默认 `None` 表示实现没有可表达的资源/face 身份；只有主 face（slot 0）的
    /// legacy 引擎会返回该 face 在字体文件内的 collection face index，其余 slot
    /// 返回 `None`。新自研引擎应覆盖本方法，为每个已注册 face 返回对应索引。
    #[doc(hidden)]
    fn font_face_index_for(&self, _face: u16) -> Option<u32> {
        None
    }

    /// 供 rustybuzz 使用的精确 face。默认把 [`Self::font_data_for`] 解释为
    /// collection face 0，以保持旧调用方的行为；新引擎必须覆盖成显式 face。
    #[doc(hidden)]
    fn shaping_face(&self, face: u16) -> Option<crate::text::ShapingFace<'_>> {
        self.font_data_for(face)
            .map(crate::text::ShapingFace::face_zero)
    }

    /// 按调用级字体选择请求返回参与 shaping 的精确 face。
    ///
    /// 默认忽略请求并转发 [`Self::shaping_face`]，保持 legacy 引擎兼容。
    /// 支持请求级 face 链的引擎必须返回请求候选链内第 `face` 个槽，
    /// 并把请求语言带入 shaping 上下文。
    #[doc(hidden)]
    fn shaping_face_styled(
        &self,
        _request: &FontSelectionRequest,
        face: u16,
    ) -> Option<crate::text::ShapingFace<'_>> {
        self.shaping_face(face)
    }

    /// 把引擎内已加载的 face slots 重新绑定到 backend 的字体上下文身份。
    ///
    /// 这是一次受控的所有权迁移：资源快照、collection face index 与 metrics
    /// 保持不变，只替换 `ResolvedFaceId.context`。默认 no-op，保证 DirectWrite
    /// legacy 路径不受影响。
    #[doc(hidden)]
    fn rebind_font_context(&mut self, _identity: FontContextIdentity) -> Result<(), FaceSlotError> {
        Ok(())
    }

    /// 当前引擎实际绑定的上下文身份；`None` 表示旧引擎没有新身份。
    #[doc(hidden)]
    fn font_context_identity(&self) -> Option<FontContextIdentity> {
        None
    }

    /// shaped cache 的引擎侧身份。默认全零，保持 legacy 缓存语义。
    #[doc(hidden)]
    fn shaping_identity(&self) -> ShapingIdentity {
        ShapingIdentity::default()
    }

    /// 当前引擎是否支持按调用级 [`FontSelectionRequest`] 重排 face 链。
    ///
    /// 默认 `false`：legacy 引擎与测试替身继续使用构造期固定字体链。
    /// 从完整 [`crate::backend_font::FontContext`] 构造的自研引擎返回 `true`。
    #[doc(hidden)]
    fn styled_font_selection_supported(&self) -> bool {
        false
    }

    /// 按完整字体选择请求解析有序候选 face 链。
    ///
    /// 返回的列表按 fallback slot 下标排列（主面在 0），每项保留完整
    /// [`ResolvedFaceId`]。默认 `None` 表示引擎没有可逐调用重排的上下文。
    #[doc(hidden)]
    fn font_selection_faces(&self, _request: &FontSelectionRequest) -> Option<Vec<Arc<FaceSlot>>> {
        None
    }

    /// 在完整文本上下文中按调用级请求解析 grapheme cluster。
    ///
    /// 默认忽略请求并转发旧 [`Self::resolve_cluster_in_text`]，保持兼容。
    #[doc(hidden)]
    fn resolve_cluster_in_text_styled(
        &self,
        _request: &FontSelectionRequest,
        text: &str,
        range: std::ops::Range<usize>,
    ) -> Option<ClusterResolution> {
        self.resolve_cluster_in_text(text, range)
    }

    /// 在调用方视觉 run 上下文中按调用级请求解析 grapheme cluster。
    #[cfg(feature = "shaping")]
    #[doc(hidden)]
    fn resolve_cluster_in_text_with_runs_styled(
        &self,
        _request: &FontSelectionRequest,
        text: &str,
        runs: &[crate::text::ShapingRun],
        range: std::ops::Range<usize>,
    ) -> Option<ClusterResolution> {
        self.resolve_cluster_in_text_with_runs(text, runs, range)
    }

    /// 按显式基础方向与调用级请求解析 grapheme cluster。
    #[cfg(feature = "shaping")]
    #[doc(hidden)]
    fn resolve_cluster_in_text_directional_styled(
        &self,
        _request: &FontSelectionRequest,
        text: &str,
        direction: y901_ui::TextDirection,
        range: std::ops::Range<usize>,
    ) -> Option<ClusterResolution> {
        self.resolve_cluster_in_text_directional(text, direction, range)
    }

    /// 按调用级请求取 shaped 字形（`face` 是请求候选链内的 fallback 槽下标）。
    ///
    /// 默认忽略请求并转发旧 [`Self::glyph_keyed_at`]。
    #[doc(hidden)]
    fn glyph_keyed_at_styled(
        &mut self,
        _request: &FontSelectionRequest,
        key: crate::text::GlyphKey,
        phase: u8,
        px: f32,
    ) -> Option<&GlyphInfo> {
        self.glyph_keyed_at(key, phase, px)
    }

    /// 按调用级请求返回主 face 的规范逻辑像素度量。
    #[doc(hidden)]
    fn primary_font_metrics_styled(
        &self,
        _request: &FontSelectionRequest,
        size_px: f32,
    ) -> Option<y901_ui::FontMetrics> {
        self.primary_font_metrics(size_px)
    }

    /// 按调用级请求返回请求候选链内某个 fallback 槽的规范度量。
    #[doc(hidden)]
    fn font_metrics_for_face_styled(
        &self,
        _request: &FontSelectionRequest,
        face: u16,
        size_px: f32,
    ) -> Option<y901_ui::FontMetrics> {
        self.font_metrics_for_face(face, size_px)
    }

    /// 按调用级请求返回参与 shaped cache 的引擎侧身份。
    #[doc(hidden)]
    fn shaping_identity_styled(&self, _request: &FontSelectionRequest) -> ShapingIdentity {
        self.shaping_identity()
    }

    /// 主 face 的规范逻辑像素度量。
    ///
    /// 默认 `None` 表示该实现没有可报告的规范化字体度量（legacy DirectWrite
    /// 与测试替身），调用方必须保持旧的保守推导（`line_gap = 0`、
    /// `units_per_em = 0`）。自研 [`MyFontEngine`](crate::MyFontEngine) 覆盖本方法，
    /// 返回与 shaping / rasterization **同一 `FaceSlot`** 的
    /// ascent / descent / line gap / units-per-em。
    #[doc(hidden)]
    fn primary_font_metrics(&self, _size_px: f32) -> Option<y901_ui::FontMetrics> {
        None
    }

    /// 指定 fallback slot 的规范逻辑像素度量。
    ///
    /// 默认 `None` 表示实现没有多 face 规范度量；[`MyFontEngine`](crate::MyFontEngine)
    /// 覆盖本方法，返回该 slot 所绑定 `FaceSlot` 的 ascent / descent / line gap。
    /// `line_font_metrics` 聚合只在 `face 0` 与 `face 1` 都提供度量时启用，
    /// 因而 legacy 引擎与测试替身保持原有单字体行为。
    #[doc(hidden)]
    fn font_metrics_for_face(&self, _face: u16, _size_px: f32) -> Option<y901_ui::FontMetrics> {
        None
    }

    /// **固定字体链上的单字符 cmap 覆盖查询**（legacy 标量诊断）。
    ///
    /// 默认 `Present`：旧实现与只关心“能出图”的引擎无需付出额外解析成本，
    /// 因而默认的 [`Self::coverage_report`] / [`Self::missing_chars`] 为空。
    /// 自研 [`MyFontEngine`](crate::MyFontEngine) 覆盖本方法，区分直接覆盖、
    /// 替身覆盖与完全缺字。它没有文本、run、script、language 或 styled
    /// request 上下文，不能代表 shaped 选面、cluster sequence 支持或
    /// [`y901_ui::TextLayoutReport`] 的诊断完整性；这些结论必须以同一次
    /// 布局报告为准。
    fn glyph_coverage(&self, _ch: char) -> GlyphCoverage {
        GlyphCoverage::Present
    }

    /// **固定字体链上的文本 cmap 覆盖报告**：返回去重后的非直接覆盖字符。
    ///
    /// 结果按字符首次出现顺序排列；同一字符只出现一次。
    /// 默认实现复用 [`Self::glyph_coverage`]，所以未覆盖该方法的引擎返回空表。
    /// 空表不代表 shaped 布局没有 `PartialSequence`、
    /// `ComplexScriptContextUnsafe` 或 glyph 0 诊断。
    fn coverage_report(&self, text: &str) -> Vec<GlyphCoverageEntry> {
        let mut seen = std::collections::BTreeSet::new();
        text.chars()
            .filter(|ch| seen.insert(*ch))
            .filter_map(|ch| match self.glyph_coverage(ch) {
                GlyphCoverage::Present => None,
                coverage => Some(GlyphCoverageEntry { ch, coverage }),
            })
            .collect()
    }

    /// **完全缺字的字符清单**（去重，按首次出现顺序）。
    ///
    /// “有替身可用”不算缺字；只有 [`GlyphCoverage::Missing`] 会进入结果。
    fn missing_chars(&self, text: &str) -> Vec<char> {
        self.coverage_report(text)
            .into_iter()
            .filter_map(|entry| (entry.coverage == GlyphCoverage::Missing).then_some(entry.ch))
            .collect()
    }

    /// **指定面的字体原始字节**（shaping 用）。
    ///
    /// 默认退化为 [`Self::font_data`]。
    fn font_data_for(&self, face: u16) -> Option<&[u8]> {
        if face == 0 {
            self.font_data()
        } else {
            None
        }
    }
    /// **字体原始字节**（shaping 用）。
    ///
    /// 默认 `None`：不提供字体字节的实现会自动跳过 shaped 路径，退回逐字符 cell 排版。
    fn font_data(&self) -> Option<&[u8]> {
        None
    }
    /// 取走脏区（消耗式协议）。
    fn take_dirty(&mut self) -> (bool, Vec<DirtyRect>);
    /// 开始一帧。
    fn begin_frame(&mut self);
    /// 释放实现持有的字体字节、图集与派生缓存（幂等）。
    ///
    /// 默认空实现保持第三方引擎兼容；仅在 runtime 终止时调用，调用后该引擎
    /// 不再用于排版或光栅化。
    fn release_resources(&mut self) {}

    /// 当前图集帧号（**诊断用**）。
    ///
    /// 默认 `0` = 该实现不维护帧号（如 DirectWrite 路径）。存在的意义是让
    /// "软渲染路径到底有没有推进帧号"可被测试断言，而不是靠读代码推断
    /// （RENDER-BUG-02 / issue #8）。
    fn frame(&self) -> u64 {
        0
    }

    /// 尚未被 [`Self::take_dirty`] 取走的脏区数量（**诊断用**）。
    ///
    /// 默认 `0` = 该实现不上报脏区。软渲染路径不上传图集，但**必须每帧消费**
    /// 脏区，否则这个数会随光栅化过的字形数单调增长。
    fn pending_dirty_len(&self) -> usize {
        0
    }
    /// 按缩放比选一级字形；默认实现**永远返回 L0**。
    ///
    /// 默认实现的语义是"这个引擎不支持缩放"——它不是错误，
    /// 只是能力差异：DirectWrite 路径没有 mip 链，也就没有更粗的级可选。
    /// **按字号取字形**（per-text 字号）。
    ///
    /// 默认实现：**忽略 `px`，委托 `glyph(ch)`** ——
    /// 这样其他 `FontEngine` 实现者（如 D3D 的 `TextEngine`）**不需要改动**就能编译，
    /// 行为与现状一致（字号参数被忽略）。
    ///
    /// 真正实现在 [`crate::font_engine::MyFontEngine`]（按 px 分开缓存并现场光栅化）。
    fn glyph_at_size(&mut self, ch: char, _px: f32) -> Option<&GlyphInfo> {
        self.glyph(ch)
    }

    /// **按字形键 + 像素字号取字形**（shaping 路径）。
    ///
    /// 默认实现忽略字号、退回 [`Self::glyph_keyed`]：第三方引擎不必立刻实现，
    /// 行为与加参数前一致。`MyFontEngine` 覆盖它，按 `px` 光栅化并分开缓存 ——
    /// 否则 shaping 用 `px_final` 排布、位图却按引擎基准字号出图
    /// （字号 30px 时字符间距翻倍、字形只有一半大）。
    fn glyph_keyed_at(
        &mut self,
        key: crate::text::GlyphKey,
        phase: u8,
        _px: f32,
    ) -> Option<&crate::font::GlyphInfo> {
        self.glyph_keyed(key, phase)
    }
    /// 按**变换栈缩放比**取字形（mip 降采样链）。
    fn glyph_at_scale(&mut self, ch: char, _scale: f32) -> Option<ScaledGlyph> {
        let g = self.glyph(ch)?.clone();
        Some(ScaledGlyph {
            level: 0,
            slot: MipSlot {
                atlas_x: g.atlas_x,
                atlas_y: g.atlas_y,
                width: g.width,
                height: g.height,
                bearing_x: g.bearing_x as f32,
                bearing_y: g.bearing_y as f32,
            },
            w: g.width,
            h: g.height,
            advance: g.advance,
        })
    }

    /// 基线高度。
    fn ascent(&self) -> f32;
    /// **基线下方的下伸高度**（基准字号下的像素值，正数）。
    ///
    /// 用途：判断"一行文本的墨迹到底有多深"。`line_height` 是**行距**（1em 字身框），
    /// 而真实墨迹深度是 `ascent + descent`，二者不相等 —— 例如 16px 的 `SimSun`
    /// 行高 16 但墨迹深度约 18，下伸字/圆字母 overshoot 会越过行框 1~2px。
    /// 需要"框必须装得下墨迹"的地方（脏区、定高控件）用这个，而不是 `line_height`。
    /// 默认实现：由 `cell_height - ascent` 反推（对测试替身与老实现保持兼容）。
    /// 真实引擎应覆盖成字体自己的 `descender`。
    fn descent(&self) -> f32 {
        (self.cell_height() - self.ascent()).max(0.0)
    }
    /// 格宽度。
    fn cell_width(&self) -> f32;
    /// 格高度。
    fn cell_height(&self) -> f32;
}

/// **字形位图顶部的屏幕 y**（唯一实现，软/硬后端都必须调用它）。
///
/// `bearing_y` 是**位图底边**相对基线的 y-up 偏移（基线处 0、上方为正、下伸为负），
/// 因此 `top = 基线 − bearing_y − 高度`，其中基线 = `origin_y + ascent`。
///
/// **行级基线只取整一次**：位图是 1:1 贴图、采样器是线性过滤，四边形落在分数像素上
/// 就会把相邻纹素混一次（"字体发糊"，见 `docs/design/text-sharpness.md`）。
/// 取整后同一行的所有字形共用一条整数基线；不同后端也必须算出同一个值，
/// 否则软渲染与 GPU 渲染会错行——所以这必须是**共享函数**，不能各写一份。
#[inline]
pub fn glyph_top(origin_y: f32, ascent: f32, bearing_y: f32, height: f32) -> f32 {
    (origin_y + ascent).round() - bearing_y - height
}

/// 删除线相对行顶部的 y 偏移；软渲染、GPU 与 Win32 后端共用同一几何基线。
#[inline]
pub fn strike_through_y(cell_h: f32) -> f32 {
    (cell_h * 0.55).floor()
}

/// legacy 文本在绘制变换缩放后的背景与装饰线几何。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LegacyTextGeometry {
    /// 缩放后的行盒高度。
    pub cell_h: f32,
    /// 下划线顶部相对设备空间行顶的偏移。
    pub underline_offset: f32,
    /// 删除线顶部相对设备空间行顶的偏移。
    pub strike_offset: f32,
    /// 装饰线在设备空间的粗细。
    pub thickness: f32,
}

/// 从逻辑 cell 高度与变换缩放推导 legacy 文本几何。
///
/// 等价于把逻辑 rect `(origin.y + cell.h - 2.0, 1.0)` 与
/// `(origin.y + strike_through_y(cell.h), 1.0)` 整体经过同一缩放变换。
#[inline]
pub(crate) fn legacy_text_geometry(cell_h: f32, scale: f32) -> LegacyTextGeometry {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let cell_h = if cell_h.is_finite() && cell_h > 0.0 {
        cell_h
    } else {
        1.0
    };
    LegacyTextGeometry {
        cell_h: cell_h * scale,
        underline_offset: (cell_h - 2.0) * scale,
        strike_offset: strike_through_y(cell_h) * scale,
        thickness: scale,
    }
}

/// 文本装饰线（下划线/删除线）的可见长度。
///
/// 空行不画装饰线；正常行只覆盖实际推进宽度，不把行尾空白或最小 cell 宽度
/// 也画上下划线。三个 shaped 后端必须共用这一判定，否则软渲染、GPU 与 Win32
/// 会在空格行上出现不同长度的横线。
#[inline]
pub fn decoration_width(text: &str, width: f32) -> f32 {
    if text.trim().is_empty() {
        return 0.0;
    }
    if width.is_finite() && width > 0.0 {
        width
    } else {
        0.0
    }
}

/// 由字号推出等宽单元格尺寸 `(宽, 高)`。
/// 为什么要独立函数：布局、字形引擎、后端必须用同一套格尺寸，否则文字与光标会错位。
pub fn cell_metrics_for(font_size: f32) -> (f32, f32) {
    let size = if font_size.is_finite() && font_size > 0.0 {
        font_size
    } else {
        1.0
    };
    ((size * 0.5).round().max(1.0), size.round().max(1.0))
}

/// 解析文本最终用于 shaping/光栅化的物理像素字号。
///
/// `style_size` 是调用方给出的**逻辑**字号；`engine_size_px` 是字体引擎创建时
/// 已按窗口 DPI 物理化的基准字号。因此只有显式 `style_size` 才乘 `dpi_scale`，
/// 缺省字号不能再乘一次。`transform_scale` 是绘制变换栈的缩放，只影响绘制，
/// 不影响布局测量。
#[inline]
pub fn physical_text_px(
    style_size: Option<f32>,
    engine_size_px: f32,
    dpi_scale: f32,
    transform_scale: f32,
) -> f32 {
    let dpi_scale = if dpi_scale.is_finite() && dpi_scale > 0.0 {
        dpi_scale
    } else {
        1.0
    };
    let transform_scale = if transform_scale.is_finite() && transform_scale > 0.0 {
        transform_scale
    } else {
        1.0
    };
    let base = match style_size {
        Some(px) if px.is_finite() && px > 0.0 => px * dpi_scale,
        _ if engine_size_px.is_finite() && engine_size_px > 0.0 => engine_size_px,
        _ => 1.0,
    };
    (base * transform_scale).max(1.0)
}

/// 将引擎基准字号的 ascent 等比换算到目标物理字号。
///
/// 这是软渲染、GPU 与 Win32 的**唯一**基线换算口径；字体自身的 ascent/em
/// 比例不随字号改变，但目标字号有可能是非整数（例如 16 × 1.25）。
#[inline]
pub fn ascent_at_size(base_ascent: f32, base_size: f32, target_size: f32) -> f32 {
    if base_size.is_finite() && base_size > 0.0 {
        base_ascent * target_size / base_size
    } else {
        base_ascent
    }
}

/// 聚合一行内实际命中的字体面的 ascent / descent，并保留主字体 line gap。
///
/// 多 face 混排几何契约：`height = max_ascent + max_descent + primary_line_gap`，
/// `baseline = max_ascent`。主字体的 `line_gap` 始终由 `primary` 提供，避免回退
/// 面切换导致行距随机变化。文本按 UAX #29 扩展字素簇切分，每个簇使用与 shaping
/// 相同的 [`FontEngine::resolve_cluster_in_text`]（Auto）渲染面；显式方向与
/// 已解析视觉 run 分别由 `line_font_metrics_for_engine_directional` /
/// `line_font_metrics_for_engine_with_runs` 处理。只有 `face 0` 与 `face 1` 都
/// 提供规范度量时才启用聚合，legacy / 单字体引擎原样返回 `primary`。
#[doc(hidden)]
pub fn line_font_metrics_for_engine(
    engine: &dyn FontEngine,
    text: &str,
    primary: y901_ui::FontMetrics,
    size_px: f32,
) -> y901_ui::FontMetrics {
    line_font_metrics_for_engine_with_resolution(engine, text, primary, size_px, |range| {
        engine.resolve_cluster_in_text(text, range)
    })
}

/// 按显式基础方向解析每个簇的渲染面，再聚合行字体度量。
///
/// 与 [`FontEngine::resolve_cluster_in_text_directional`] 共用同一套 Bidi
/// visual runs，保证行高/基线与方向化 shaping 的选面结果一致。`line_gap`
/// 始终来自 `primary`。
#[cfg(feature = "shaping")]
#[doc(hidden)]
pub fn line_font_metrics_for_engine_directional(
    engine: &dyn FontEngine,
    text: &str,
    primary: y901_ui::FontMetrics,
    size_px: f32,
    direction: y901_ui::TextDirection,
) -> y901_ui::FontMetrics {
    line_font_metrics_for_engine_with_resolution(engine, text, primary, size_px, |range| {
        engine.resolve_cluster_in_text_directional(text, direction, range)
    })
}

/// 按调用方已解析的视觉 run 解析每个簇的渲染面，再聚合行字体度量。
///
/// 与 [`FontEngine::resolve_cluster_in_text_with_runs`] 共用同一组视觉 run，
/// 保证行高/基线与 runs shaping 的选面结果一致。`line_gap` 始终来自 `primary`。
#[cfg(feature = "shaping")]
#[doc(hidden)]
pub fn line_font_metrics_for_engine_with_runs(
    engine: &dyn FontEngine,
    text: &str,
    primary: y901_ui::FontMetrics,
    size_px: f32,
    runs: &[crate::text::ShapingRun],
) -> y901_ui::FontMetrics {
    line_font_metrics_for_engine_with_resolution(engine, text, primary, size_px, |range| {
        engine.resolve_cluster_in_text_with_runs(text, runs, range)
    })
}

/// 按调用级字体选择请求与显式基础方向聚合多 face 行度量。
#[cfg(feature = "shaping")]
#[doc(hidden)]
pub fn line_font_metrics_for_engine_styled_directional(
    engine: &dyn FontEngine,
    request: &FontSelectionRequest,
    text: &str,
    primary: y901_ui::FontMetrics,
    size_px: f32,
    direction: y901_ui::TextDirection,
) -> y901_ui::FontMetrics {
    line_font_metrics_for_engine_with_parts(
        text,
        primary,
        |face| engine.font_metrics_for_face_styled(request, face, size_px),
        |range| engine.resolve_cluster_in_text_directional_styled(request, text, direction, range),
    )
}

/// 按调用级字体选择请求与已解析视觉 run 聚合多 face 行度量。
#[cfg(feature = "shaping")]
#[doc(hidden)]
pub fn line_font_metrics_for_engine_styled_with_runs(
    engine: &dyn FontEngine,
    request: &FontSelectionRequest,
    text: &str,
    primary: y901_ui::FontMetrics,
    size_px: f32,
    runs: &[crate::text::ShapingRun],
) -> y901_ui::FontMetrics {
    line_font_metrics_for_engine_with_parts(
        text,
        primary,
        |face| engine.font_metrics_for_face_styled(request, face, size_px),
        |range| engine.resolve_cluster_in_text_with_runs_styled(request, text, runs, range),
    )
}

/// 按调用级字体选择请求（Auto 方向）聚合多 face 行度量。
#[doc(hidden)]
pub fn line_font_metrics_for_engine_styled(
    engine: &dyn FontEngine,
    request: &FontSelectionRequest,
    text: &str,
    primary: y901_ui::FontMetrics,
    size_px: f32,
) -> y901_ui::FontMetrics {
    line_font_metrics_for_engine_with_parts(
        text,
        primary,
        |face| engine.font_metrics_for_face_styled(request, face, size_px),
        |range| engine.resolve_cluster_in_text_styled(request, text, range),
    )
}

fn line_font_metrics_for_engine_with_resolution(
    engine: &dyn FontEngine,
    text: &str,
    primary: y901_ui::FontMetrics,
    size_px: f32,
    mut resolve: impl FnMut(std::ops::Range<usize>) -> Option<ClusterResolution>,
) -> y901_ui::FontMetrics {
    line_font_metrics_for_engine_with_parts(
        text,
        primary,
        |face| engine.font_metrics_for_face(face, size_px),
        &mut resolve,
    )
}

fn line_font_metrics_for_engine_with_parts(
    text: &str,
    primary: y901_ui::FontMetrics,
    mut face_metrics: impl FnMut(u16) -> Option<y901_ui::FontMetrics>,
    mut resolve: impl FnMut(std::ops::Range<usize>) -> Option<ClusterResolution>,
) -> y901_ui::FontMetrics {
    if face_metrics(0).is_none() || face_metrics(1).is_none() {
        return primary;
    }
    let mut ascent = primary.ascent();
    let mut descent = primary.descent();
    let boundaries = crate::text::cluster_boundaries(text);
    for pair in boundaries.windows(2) {
        let range = pair[0]..pair[1];
        let face = resolve(range)
            .map(|resolution| resolution.render_slot())
            .unwrap_or(0);
        let Some(metrics) = face_metrics(face) else {
            continue;
        };
        ascent = ascent.max(metrics.ascent());
        descent = descent.max(metrics.descent());
    }
    y901_ui::FontMetrics::new(
        ascent,
        descent,
        primary.line_gap(),
        primary.size_px(),
        primary.units_per_em(),
    )
}

#[cfg(test)]
mod dpi_scale_tests {
    use super::{ascent_at_size, cell_metrics_for, legacy_text_geometry, physical_text_px};

    /// **DPI 缩放后，字号层级顺序必须保持**，且 cell 必须变大。
    ///
    /// 只断言"顺序 + 变大"，**不锁死具体数值**（字体/字号可调）。
    #[test]
    fn dpi_scale_grows_cell_and_preserves_order() {
        let base = cell_metrics_for(16.0 * 1.25);
        let title = cell_metrics_for(18.0 * 1.25);
        let secondary = cell_metrics_for(13.0 * 1.25);
        assert!(
            title.0 > base.0 && base.0 > secondary.0,
            "缩放后层级顺序必须保持：标题 > 正文 > 表头"
        );
        assert!(
            base.0 > cell_metrics_for(16.0).0,
            "1.25 缩放后 cell 必须更大"
        );
    }

    #[test]
    fn engine_default_size_is_already_physical() {
        assert_eq!(physical_text_px(None, 20.0, 2.0, 1.0), 20.0);
        assert_eq!(physical_text_px(Some(10.0), 20.0, 2.0, 1.0), 20.0);
        assert_eq!(physical_text_px(Some(10.0), 20.0, 2.0, 0.5), 10.0);
        assert_eq!(physical_text_px(None, 20.0, 2.0, 0.5), 10.0);
    }

    #[test]
    fn ascent_scales_from_the_engine_font_size() {
        let ascent = ascent_at_size(16.0, 20.0, 25.0);
        assert!((ascent - 20.0).abs() < 1e-6, "ascent = {ascent}");
    }

    #[test]
    fn legacy_text_geometry_scales_cell_and_decorations_proportionally() {
        let unscaled = legacy_text_geometry(16.0, 1.0);
        assert_eq!(unscaled.cell_h, 16.0);
        assert_eq!(unscaled.underline_offset, 14.0);
        assert_eq!(unscaled.strike_offset, 8.0);
        assert_eq!(unscaled.thickness, 1.0);

        let doubled = legacy_text_geometry(16.0, 2.0);
        assert_eq!(doubled.cell_h, 32.0);
        assert_eq!(doubled.underline_offset, 28.0);
        assert_eq!(doubled.strike_offset, 16.0);
        assert_eq!(doubled.thickness, 2.0);

        let halved = legacy_text_geometry(16.0, 0.5);
        assert_eq!(halved.cell_h, 8.0);
        assert_eq!(halved.underline_offset, 7.0);
        assert_eq!(halved.strike_offset, 4.0);
        assert_eq!(halved.thickness, 0.5);
    }
}
