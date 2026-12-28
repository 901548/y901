//! **文本 shaping 与双向文本**（soft/GPU 渲染、`TextInput` 与 `TextArea`
//! 的 shaped 光标/折行已接入）。
//!
//! ## 这个模块解决什么
//!
//! 现有文本管线是"**逐字符查 cmap + 等宽 cell 推进**"（见 `font_engine`）。
//! 它足以排版 CJK 与拉丁文，但对**复杂文本**无能为力：
//!
//! - 阿拉伯语/希伯来语：要从右往左排，且字符按位置**连写**成不同字形；
//! - 印度语系：一个"视觉音节"由多个字符重组（`ि` 会跑到辅音左边）；
//! - 连字/kerning：`fi` 可能是一个字形，字距也不等于 advance 之和；
//! - 混合方向：一段文字里同时有 LTR 与 RTL，需要按 Unicode Bidi 算法重排。
//!
//! 这些都**不是**"多查一次 cmap"能解决的，必须有 shaping 引擎。
//! 本模块用 `rustybuzz`（HarfBuzz 的纯 Rust 移植，MIT，复用我们已钉的
//! `ttf-parser 0.25`）做字形映射，用 [`unicode_bidi`] 做方向重排。
//!
//! ## 为什么默认不启用
//!
//! `rustybuzz` 在 `shaping` feature 之后。默认构建仍走 cell 路径：
//!
//! - 像素基线、启动时间、二进制体积都不变（既有门禁继续有效）；
//! - 需要复杂文本的应用显式 `features = ["shaping"]`；
//! - 这样"加 shaping"不会一次性改变所有应用的排版结果（避免整站重排 + 基线全红）。
//!
//! ## 与渲染层的边界
//!
//! 本模块只产出布局（字形 id + 位置 + advance + 光标停靠点），**不画像素**。
//! Soft、GPU 与文本度量在 `shaping` feature 下统一调用
//! `shape_text_by_cluster`：它按段落/Bidi 视觉 run 切分，再把每个 run 按
//! 脚本与字体面 itemize，并把完整 grapheme cluster 交给
//! `FontEngine::face_for_cluster` 选面，避免组合记号被拆进不同 run。显式方向/
//! 脚本会传给 shaper。图集键使用 [`GlyphKey`]，同一字符在不同上下文/字体面
//! 对应不同字形。`TextInput` 通过 `TextMetrics::caret_x` /
//! `caret_offset` 消费 shaped 光标表；`TextArea` 通过
//! `TextMetrics::shaped_line` 消费同一份宽度与光标表，并据此做 shaped
//! 软换行、命中与选区。`TextLabel` 等比例文本控件通过共享
//! `ProportionalEngine` / `TextLayoutCache` 消费同一份折行与 shaped 行盒，
//! 使测量与绘制保持同源。
//!
//! shaped 布局在写回 `LaidGlyph.cluster` 前先经过私有的 multi-fragment
//! mapping 校验：真实 rustybuzz glyph 必须获得唯一 ownership，fragment/item
//! 源码区间必须在合法 UTF-8 边界上完整连续覆盖；Bidi visual run 可以切进全局
//! grapheme，由半开 cluster envelope 与共享 grapheme association 表达。cluster
//! anchor 必须是非空 fragment/item 内的合法 UTF-8 边界，caret 表只取全局
//! grapheme 边界与行尾，不在被切开的 grapheme 内部发明停靠点。结构错误 fail
//! closed；glyph 0 等可恢复缺字仍返回布局并进入 structured diagnostics。
//!
//! 下面 `#[doc(hidden)]` 的 runs-aware 函数与类型是 renderer/backend 之间的
//! 实现桥接，不是稳定公共 API；mapping 类型本身仍保持 private。

/// Soft 与 Win32 shaped-layout 缓存共用的总保留字节预算。
///
/// 预算按被缓存条目的结构体、容器容量与嵌套报告估算，用于限制长期内存；
/// 不包含分配器元数据、共享字体资源字节或 GPU/驱动内存。
#[doc(hidden)]
pub const SHAPED_LAYOUT_CACHE_MAX_BYTES: usize = 4 * 1024 * 1024;

/// 单个 shaped-layout 条目允许进入缓存的最大估算字节数。
///
/// 更大的布局仍正常返回给当前调用，但不会被缓存，避免单条超长文本冲刷
/// 整个热缓存。
#[doc(hidden)]
pub const SHAPED_LAYOUT_CACHE_ENTRY_MAX_BYTES: usize = 1024 * 1024;

mod bidi;
mod cluster;
mod diagnostics;
pub mod layout;
#[allow(dead_code)]
mod mapping;
pub(crate) mod script;
#[cfg(feature = "shaping")]
mod shape;

pub use bidi::{
    paragraph_level, reorder_visual, visual_runs, visual_runs_of, visual_runs_with_base, VisualRun,
};
pub use cluster::{cluster_boundaries, visual_to_logical};

/// 组合记号判定（布局层用它识别必须 shaping 的文字）。
pub use cluster::is_combining_mark as is_combining_mark_char;
#[cfg(feature = "shaping")]
#[doc(hidden)]
pub use diagnostics::{
    AssociationCompleteness, FragmentId, GlyphEvidenceId, OwnershipCompleteness, SourceRange,
};
#[cfg(feature = "shaping")]
pub use layout::shape_text;
#[cfg(feature = "shaping")]
pub use layout::shape_text_by_cluster;
#[cfg(feature = "shaping")]
pub use layout::shape_text_by_cluster_with_direction;
#[cfg(feature = "shaping")]
pub use layout::shape_text_by_cluster_with_direction_and_faces;
#[cfg(feature = "shaping")]
pub use layout::shape_text_by_cluster_with_faces;
pub use layout::{
    face_segments, needs_shaping, place_run, CaretStop, FaceSegment, LaidGlyph, ShapedLayout,
};
#[cfg(feature = "shaping")]
pub use layout::{
    shape_text_by_cluster_with_direction_and_resolution,
    shape_text_by_cluster_with_direction_and_resolution_at, MissingGlyphDiagnostic,
    MissingGlyphReason, ShapedLayoutReport, MAX_MISSING_GLYPH_DIAGNOSTICS,
};
#[cfg(feature = "shaping")]
#[doc(hidden)]
pub use layout::{
    shape_text_by_cluster_with_runs_and_faces, shape_text_by_cluster_with_runs_and_resolution,
    shape_text_by_cluster_with_runs_and_resolution_at, ShapedRunCaretStop, ShapedRunsReport,
    ShapingRun,
};
#[cfg(feature = "shaping")]
pub(crate) use shape::shape_run_with_shaping_face_context;
#[cfg(feature = "shaping")]
pub use shape::{
    shape_run, shape_run_in_face, shape_run_in_face_with_context, shape_run_with_context,
    ShapeContext, ShaperError,
};
/// shaping 上下文使用的 Unicode script 类型。
pub use unicode_script::Script;

/// 一次 shaping 所需的精确 face 数据。
///
/// `data` 是完整字体资源，`face_index` 是 TTC/OTC collection face index；
/// 它与 fallback slot（[`GlyphKey::face`]）是不同维度。
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct ShapingFace<'a> {
    data: &'a [u8],
    face_index: u32,
    resolved_face: Option<crate::backend_font::ResolvedFaceId>,
    #[cfg_attr(not(feature = "shaping"), allow(dead_code))]
    language: Option<std::sync::Arc<str>>,
}

impl<'a> ShapingFace<'a> {
    /// 构造显式 face。
    pub const fn new(data: &'a [u8], face_index: u32) -> Self {
        Self {
            data,
            face_index,
            resolved_face: None,
            language: None,
        }
    }

    /// 构造带精确 `ResolvedFaceId` 的 face。
    ///
    /// 新 Typography 生产路径必须使用本构造器；布局层会验证它与覆盖决策选择的
    /// face 完全一致，避免 shaping 与 rasterization 落到不同资源。
    pub fn with_resolved_face(
        data: &'a [u8],
        face_index: u32,
        resolved_face: &crate::backend_font::ResolvedFaceId,
    ) -> Self {
        Self {
            data,
            face_index,
            resolved_face: Some(resolved_face.clone()),
            language: None,
        }
    }

    /// 兼容旧路径：把同一字节按 collection face 0 解释。
    pub const fn face_zero(data: &'a [u8]) -> Self {
        Self::new(data, 0)
    }

    /// 完整字体资源字节。
    pub const fn data(&self) -> &'a [u8] {
        self.data
    }

    /// collection face index。
    pub const fn face_index(&self) -> u32 {
        self.face_index
    }

    /// 新 Typography 路径的精确 face 身份；旧兼容路径为 `None`。
    pub fn resolved_face(&self) -> Option<&crate::backend_font::ResolvedFaceId> {
        self.resolved_face.as_ref()
    }

    /// 附加入 rustybuzz 的受限语言标签。
    ///
    /// 这是 crate 内 builder：公开 shaping 入口继续保持 language-neutral，
    /// 只有新 Typography 引擎会把已冻结的请求语言带到这里。
    pub(crate) fn with_language(mut self, language: Option<&str>) -> Self {
        self.language = language.map(std::sync::Arc::from);
        self
    }

    /// 当前 face 携带的语言标签。
    #[cfg_attr(not(feature = "shaping"), allow(dead_code))]
    pub(crate) fn language(&self) -> Option<&str> {
        self.language.as_deref()
    }
}

/// 字形缓存键：**同一字符在不同上下文会映射到不同字形**，所以键必须带 face 与 glyph id。
///
/// 为什么不用 `char`：`fi` 连字、阿拉伯语的词中形、印度语系的重组音节都是
/// "多个字符 → 一个/多个不同字形"的关系，用 `char` 作键会让不同上下文共用同一张位图。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GlyphKey {
    /// 字体面序号（回退链里的第几个字体）。
    pub face: u16,
    /// 该字体内部的字形 id。
    pub glyph: u32,
}

impl GlyphKey {
    /// 构造键。
    pub const fn new(face: u16, glyph: u32) -> Self {
        Self { face, glyph }
    }

    /// **legacy cell 路径的兼容键**：把字符码点当作 glyph 字段（face 固定 0）。
    ///
    /// 这**不是**与 shaped glyph 隔离的命名空间：真实的主 face 也使用
    /// `face == 0`，因此当 shaped glyph id 恰好等于 Unicode 标量值时，
    /// `from_char(ch)` 与 `GlyphKey::new(0, glyph_id)` 会产生相同的键。
    /// 同一张图集（或任何共享 `GlyphKey` 的缓存）不得混用 legacy 字符键与
    /// shaped glyph 键；需要 shaped 身份时请始终传真实 `(fallback_slot, glyph_id)`。
    pub const fn from_char(ch: char) -> Self {
        Self {
            face: 0,
            glyph: ch as u32,
        }
    }
}

/// 一个已完成 shaping 的字形。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapedGlyph {
    /// 图集/字体查找键。
    pub key: GlyphKey,
    /// 相对行首的 x 偏移（像素，已含 kerning/连字造成的位移）。
    pub x: f32,
    /// 相对基线的 y 偏移（像素，正 = 向下，已从字体 Y-up 翻转为屏幕坐标）。
    pub y: f32,
    /// 本字形的推进量（像素）。
    pub advance: f32,
    /// 该字形对应的**源字符**区间（字节偏移，用于光标/选区映射）。
    pub cluster: usize,
}

/// 一段同方向、同字体、同字号的字形序列。
#[derive(Clone, Debug, PartialEq)]
pub struct ShapedRun {
    /// 这段文字的**逻辑**字节区间（在原始字符串里的起止）。
    pub range: std::ops::Range<usize>,
    /// 方向：`true` = 从右往左。
    pub rtl: bool,
    /// 字形序列：RTL 时按**视觉顺序**（从左到右）存储，便于直接绘制。
    pub glyphs: Vec<ShapedGlyph>,
    /// 整段宽度（像素）。
    pub width: f32,
}

impl ShapedRun {
    /// 空 run。
    pub fn empty() -> Self {
        Self {
            range: 0..0,
            rtl: false,
            glyphs: Vec::new(),
            width: 0.0,
        }
    }

    /// 按视觉顺序返回字形个数。
    pub fn len(&self) -> usize {
        self.glyphs.len()
    }

    /// 是否没有字形。
    pub fn is_empty(&self) -> bool {
        self.glyphs.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyph_key_distinguishes_face_and_glyph() {
        let a = GlyphKey::new(0, 42);
        let b = GlyphKey::new(1, 42);
        let c = GlyphKey::new(0, 43);
        assert_ne!(a, b, "不同字体的同号字形不能共用一个槽位");
        assert_ne!(a, c);
        assert_eq!(a, GlyphKey::new(0, 42));
    }

    #[test]
    fn char_key_documents_shared_face_zero_legacy_namespace() {
        let key = GlyphKey::from_char('中');
        assert_eq!(key.face, 0);
        assert_eq!(key.glyph, '中' as u32);
        // legacy 键与主 face 的真实 glyph 键共享 face 0；调用方不得在同一图集混用。
        assert_eq!(key, GlyphKey::new(0, '中' as u32));
        assert_ne!(GlyphKey::from_char('A'), GlyphKey::new(1, u32::from('A')));
        assert_ne!(GlyphKey::from_char('a'), GlyphKey::new(0, 0));
    }

    #[test]
    fn empty_run_is_empty() {
        let run = ShapedRun::empty();
        assert!(run.is_empty());
        assert_eq!(run.len(), 0);
        assert_eq!(run.width, 0.0);
    }
}
