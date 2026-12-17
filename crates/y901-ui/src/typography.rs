//! T1 typography 基础类型。
//!
//! 本模块只冻结 Typography 的公共数据契约：字体选择轴、度量与字体上下文
//! generation。它不解析字体、不实现 fallback，也不改变现有 `TextStyle` /
//! `CellGridEngine` 的行为。新的排版路径必须显式 opt-in 后才能消费这里的
//! 类型。

use std::fmt;
use std::sync::Arc;

use crate::color::TextStyle;
use crate::text_layout::LineHeight;

/// 字体族名称。
///
/// 保存调用方给出的族名原文，不做模糊匹配或系统字体枚举。`Default` 是所有
/// 平台都可理解的通用族名 `"sans-serif"`；真实解析仍由后续阶段的后端完成。
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FontFamily(Arc<str>);

impl FontFamily {
    /// 从族名字符串构造。空字符串是调用方错误，但为了保持构造简单这里只做
    /// 调试断言，不在运行时改写输入。
    pub fn new(name: impl Into<String>) -> Self {
        let name: Arc<str> = name.into().into();
        debug_assert!(!name.is_empty(), "FontFamily 名称不能为空");
        Self(name)
    }

    /// 原始字体族名。
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// 是否为空字符串。
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl Default for FontFamily {
    fn default() -> Self {
        Self(Arc::from("sans-serif"))
    }
}

impl fmt::Display for FontFamily {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for FontFamily {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for FontFamily {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

/// OpenType/CSS 语义的字体字重，合法范围为 `1..=1000`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FontWeight(u16);

impl FontWeight {
    /// 合法字重下限。
    pub const MIN: u16 = 1;
    /// 合法字重上限。
    pub const MAX: u16 = 1000;
    /// 常规字重（400）。
    pub const NORMAL: Self = Self(400);
    /// 粗体字重（700）。
    pub const BOLD: Self = Self(700);

    /// 构造合法字重；越界返回 `None`，不会静默钳制。
    pub const fn new(weight: u16) -> Option<Self> {
        if weight >= Self::MIN && weight <= Self::MAX {
            Some(Self(weight))
        } else {
            None
        }
    }

    /// 原始数值。
    pub const fn get(self) -> u16 {
        self.0
    }
}

impl Default for FontWeight {
    fn default() -> Self {
        Self::NORMAL
    }
}

/// 字体字形样式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FontStyle {
    /// 正体。
    #[default]
    Normal,
    /// 斜体（字体自带 italic face 优先）。
    Italic,
    /// 倾斜（没有 italic face 时的几何倾斜语义）。
    Oblique,
}

/// 应用显式配置的 fallback 字体序列。
///
/// 顺序即优先级，构造后保持不变；空列表表示只使用主字体与平台策略。
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct FontFallback(Vec<FontFamily>);

impl FontFallback {
    /// 按给定顺序构造 fallback 列表。
    pub fn new(families: impl IntoIterator<Item = FontFamily>) -> Self {
        Self(families.into_iter().collect())
    }

    /// 空 fallback 列表。
    pub const fn empty() -> Self {
        Self(Vec::new())
    }

    /// 按优先级排列的字体族切片。
    pub fn families(&self) -> &[FontFamily] {
        &self.0
    }

    /// 是否没有显式 fallback。
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// fallback 字体族数量。
    pub fn len(&self) -> usize {
        self.0.len()
    }
}

impl From<Vec<FontFamily>> for FontFallback {
    fn from(value: Vec<FontFamily>) -> Self {
        Self(value)
    }
}

/// 字体上下文级的默认 fallback 策略。
///
/// T1 只冻结数据契约：`FontContext` 持有它，并在策略变化时递增上下文
/// revision。它不代表平台字体集合，也不实现真实 fallback 选择。
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct FontPolicy {
    fallback: FontFallback,
}

impl FontPolicy {
    /// 空策略：不额外声明 fallback 字体。
    pub const fn new() -> Self {
        Self {
            fallback: FontFallback(Vec::new()),
        }
    }

    /// 用给定 fallback 顺序构造策略。
    pub fn with_fallback(fallback: FontFallback) -> Self {
        Self { fallback }
    }

    /// 当前策略声明的 fallback 顺序。
    pub fn fallback(&self) -> &FontFallback {
        &self.fallback
    }

    /// 替换 fallback 顺序。
    pub fn set_fallback(&mut self, fallback: FontFallback) {
        self.fallback = fallback;
    }
}

/// 字体的逻辑像素度量。
///
/// 符号约定：`ascent >= 0`（基线以上）、`descent >= 0`（基线以下）、
/// `line_gap >= 0`。原始字体单位到逻辑像素的换算和方向翻转由 render 层完成，
/// 这里只接收归一化后的值。
///
/// 本类型描述的是字体的名义度量，**不是** glyph ink bounds；下伸字、重音、
/// emoji 的实际墨迹可以超出 `ascent + descent`。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FontMetrics {
    ascent: f32,
    descent: f32,
    line_gap: f32,
    size_px: f32,
    units_per_em: u16,
}

impl FontMetrics {
    /// 构造归一化后的逻辑像素度量。负数与非有限值按 `0.0` 处理，确保
    /// `ascent` / `descent` / `line_gap` 始终非负且有限。
    pub fn new(ascent: f32, descent: f32, line_gap: f32, size_px: f32, units_per_em: u16) -> Self {
        Self {
            ascent: finite_non_negative(ascent),
            descent: finite_non_negative(descent),
            line_gap: finite_non_negative(line_gap),
            size_px: finite_non_negative(size_px),
            units_per_em,
        }
    }

    /// 基线以上的名义高度（逻辑像素，非负）。
    pub const fn ascent(self) -> f32 {
        self.ascent
    }

    /// 基线以下的名义深度（逻辑像素，非负）。
    pub const fn descent(self) -> f32 {
        self.descent
    }

    /// 字体建议的行间空隙（逻辑像素，非负）。
    pub const fn line_gap(self) -> f32 {
        self.line_gap
    }

    /// 度量对应的字号（逻辑像素）。
    pub const fn size_px(self) -> f32 {
        self.size_px
    }

    /// 每 em 的字体单位；`0` 表示调用方没有提供该信息。
    pub const fn units_per_em(self) -> u16 {
        self.units_per_em
    }

    /// 名义自然行盒高度：`ascent + descent + line_gap`。
    pub fn natural_line_height(self) -> f32 {
        let height = self.ascent + self.descent + self.line_gap;
        if height.is_finite() {
            height.max(0.0)
        } else {
            0.0
        }
    }
}

/// UI 缓存使用的字体 generation。
///
/// 它是由 `(FontContextIdentity, FontContextRevision)` 组成的不可变值，不是
/// 另一个独立分配器。真实上下文使用非零 `context`；`context == 0` 是给尚未
/// 接入 `FontContext` 的旧 `TextMetrics` 兼容用的 legacy 编码。
///
/// **legacy generation 只保证在单一 backend lifetime 内有效**，不保证跨
/// backend 唯一。替换 legacy backend 且 `UiTree` 存活时，必须显式清理布局缓存。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FontGeneration {
    context: u64,
    revision: u64,
}

impl FontGeneration {
    /// 旧 `TextMetrics::font_revision()` 的兼容编码。
    ///
    /// `context` 固定为 `0`；不同 backend 的相同 `revision` 会得到相同值，
    /// 因此不具备跨 backend 唯一性。
    pub const fn legacy(revision: u64) -> Self {
        Self {
            context: 0,
            revision,
        }
    }

    /// 由真实的 FontContext identity 与 revision 构造。
    ///
    /// 两者都必须非零；`0` 是无效/耗尽哨兵，因此非法输入返回 `None`。
    pub const fn from_parts(context: u64, revision: u64) -> Option<Self> {
        if context == 0 || revision == 0 {
            None
        } else {
            Some(Self { context, revision })
        }
    }

    /// FontContext identity；`0` 表示 legacy。
    pub const fn context(self) -> u64 {
        self.context
    }

    /// FontContext revision；legacy 路径直接保存旧 `font_revision()`。
    pub const fn revision(self) -> u64 {
        self.revision
    }

    /// 是否是旧 `font_revision()` 的兼容编码。
    pub const fn is_legacy(self) -> bool {
        self.context == 0
    }
}

/// T1 的 Typography 样式：字体选择轴、字号与行高策略。
///
/// 颜色、背景与下划线仍由现有 [`TextStyle`] 承载。使用私有字段 + builder，
/// 后续增加轴时不会破坏调用方。
#[derive(Clone, Debug, PartialEq)]
pub struct TypographyStyle {
    family: FontFamily,
    weight: FontWeight,
    style: FontStyle,
    size: Option<f32>,
    fallback: FontFallback,
    line_height: LineHeight,
}

impl Default for TypographyStyle {
    fn default() -> Self {
        Self::new(FontFamily::default())
    }
}

impl TypographyStyle {
    /// 用主字体族构造默认样式：常规字重、正体、backend 默认字号、无显式
    /// fallback、`LineHeight::Normal`。
    pub fn new(family: impl Into<FontFamily>) -> Self {
        Self {
            family: family.into(),
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            size: None,
            fallback: FontFallback::empty(),
            line_height: LineHeight::Normal,
        }
    }

    /// 从旧 [`TextStyle`] 迁移颜色之外的轴。
    ///
    /// 旧 `TextStyle` 不携带字体族，因此这里使用 [`FontFamily::default`] 的
    /// 通用族名；新路径应显式设置 family，不能只依赖旧的 `bold` / `italic`。
    pub fn from_text_style(style: &TextStyle) -> Self {
        Self::from_text_style_with_family(style, FontFamily::default())
    }

    /// 从旧 [`TextStyle`] 迁移，并显式指定主字体族。
    pub fn from_text_style_with_family(style: &TextStyle, family: impl Into<FontFamily>) -> Self {
        Self {
            family: family.into(),
            weight: if style.bold {
                FontWeight::BOLD
            } else {
                FontWeight::NORMAL
            },
            style: if style.italic {
                FontStyle::Italic
            } else {
                FontStyle::Normal
            },
            size: normalized_size(style.size),
            fallback: FontFallback::empty(),
            line_height: LineHeight::Normal,
        }
    }

    /// 替换主字体族。
    pub fn with_family(mut self, family: impl Into<FontFamily>) -> Self {
        self.family = family.into();
        self
    }

    /// 设置字重。
    pub fn with_weight(mut self, weight: FontWeight) -> Self {
        self.weight = weight;
        self
    }

    /// 设置字形样式。
    pub fn with_style(mut self, style: FontStyle) -> Self {
        self.style = style;
        self
    }

    /// 设置逻辑像素字号；非正或非有限值会清回 backend 默认字号。
    pub fn with_size(mut self, size_px: f32) -> Self {
        self.size = normalized_size(Some(size_px));
        self
    }

    /// 清除显式字号，使用 backend 默认字号。
    pub fn with_default_size(mut self) -> Self {
        self.size = None;
        self
    }

    /// 设置显式 fallback 顺序。
    pub fn with_fallback(mut self, fallback: FontFallback) -> Self {
        self.fallback = fallback;
        self
    }

    /// 设置行高策略。
    pub fn with_line_height(mut self, line_height: LineHeight) -> Self {
        self.line_height = line_height;
        self
    }

    /// 主字体族。
    pub fn family(&self) -> &FontFamily {
        &self.family
    }

    /// 字重。
    pub fn weight(&self) -> FontWeight {
        self.weight
    }

    /// 字形样式。
    pub fn style(&self) -> FontStyle {
        self.style
    }

    /// 显式逻辑像素字号。
    pub fn size(&self) -> Option<f32> {
        self.size
    }

    /// 显式 fallback 列表。
    pub fn fallback(&self) -> &FontFallback {
        &self.fallback
    }

    /// 行高策略。
    pub fn line_height(&self) -> LineHeight {
        self.line_height
    }

    /// 投影到旧 [`TextStyle`] 的字体相关轴（颜色等保持默认值）。
    ///
    /// 仅用于 T1 的旧排版路径兼容：缓存键仍以 [`TypographyStyle::cache_key`]
    /// 为准，不能让新路径把旧 `bold` / `italic` 当作唯一字体选择来源。
    pub(crate) fn legacy_text_style(&self) -> TextStyle {
        TextStyle {
            size: self.size,
            bold: self.weight.get() >= 600,
            italic: matches!(self.style, FontStyle::Italic | FontStyle::Oblique),
            ..TextStyle::default()
        }
    }

    pub(crate) fn cache_key(&self) -> TypographyStyleKey {
        TypographyStyleKey {
            family: self.family.clone(),
            weight: self.weight,
            style: self.style,
            size_bits: self.size.map(f32::to_bits),
            fallback: self.fallback.clone(),
            line_height_bits: line_height_key_bits(self.line_height),
        }
    }
}

/// 可哈希的 Typography 样式身份（仅 crate 内缓存使用）。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct TypographyStyleKey {
    family: FontFamily,
    weight: FontWeight,
    style: FontStyle,
    size_bits: Option<u32>,
    fallback: FontFallback,
    line_height_bits: u64,
}

fn normalized_size(size: Option<f32>) -> Option<f32> {
    size.filter(|px| px.is_finite() && *px > 0.0)
}

fn finite_non_negative(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn line_height_key_bits(line_height: LineHeight) -> u64 {
    match line_height {
        LineHeight::Normal => 0,
        LineHeight::Fixed(px) => (1u64 << 32) | u64::from(px.to_bits()),
        LineHeight::Multiple(multiple) => (2u64 << 32) | u64::from(multiple.to_bits()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Color;

    #[test]
    fn font_weight_accepts_only_the_opentype_range() {
        assert_eq!(FontWeight::new(0), None);
        assert_eq!(FontWeight::new(1), FontWeight::new(1));
        assert_eq!(FontWeight::new(1000).map(FontWeight::get), Some(1000));
        assert_eq!(FontWeight::new(1001), None);
        assert_eq!(FontWeight::NORMAL.get(), 400);
        assert_eq!(FontWeight::BOLD.get(), 700);
    }

    #[test]
    fn font_generation_is_a_composed_context_and_revision() {
        let a = FontGeneration::from_parts(7, 1).expect("valid generation");
        let b = FontGeneration::from_parts(8, 1).expect("valid generation");
        let c = FontGeneration::from_parts(7, 2).expect("valid generation");
        assert_ne!(a, b, "相同 revision 的不同 context 必须不同");
        assert_ne!(a, c, "同 context 的 revision 变化必须不同");
        assert!(!a.is_legacy());
        assert_eq!(a.context(), 7);
        assert_eq!(a.revision(), 1);

        let legacy = FontGeneration::legacy(0);
        assert!(legacy.is_legacy());
        assert_eq!(legacy.context(), 0);
        assert_eq!(legacy.revision(), 0);
        assert_ne!(legacy, a);
        assert_eq!(FontGeneration::from_parts(0, 1), None);
        assert_eq!(FontGeneration::from_parts(1, 0), None);
    }

    #[test]
    fn font_metrics_normalize_negative_and_non_finite_values() {
        let metrics = FontMetrics::new(12.0, -4.0, f32::NAN, 16.0, 2048);
        assert_eq!(metrics.ascent(), 12.0);
        assert_eq!(metrics.descent(), 0.0);
        assert_eq!(metrics.line_gap(), 0.0);
        assert_eq!(metrics.size_px(), 16.0);
        assert_eq!(metrics.units_per_em(), 2048);
        assert_eq!(metrics.natural_line_height(), 12.0);

        let normal = FontMetrics::new(12.0, 4.0, 2.0, 16.0, 1000);
        assert_eq!(normal.natural_line_height(), 18.0);
    }

    #[test]
    fn typography_style_maps_legacy_axes_and_hashes_all_cache_fields() {
        let legacy = TextStyle::fg(Color::WHITE).size(18.0).bold();
        let style = TypographyStyle::from_text_style_with_family(&legacy, "DejaVu Sans");
        assert_eq!(style.family().as_str(), "DejaVu Sans");
        assert_eq!(style.weight(), FontWeight::BOLD);
        assert_eq!(style.style(), FontStyle::Normal);
        assert_eq!(style.size(), Some(18.0));

        let base = TypographyStyle::new("DejaVu Sans").with_size(16.0);
        let same = base.clone();
        assert_eq!(base.cache_key(), same.cache_key());
        assert_ne!(
            base.cache_key(),
            base.clone().with_weight(FontWeight::BOLD).cache_key()
        );
        assert_ne!(
            base.cache_key(),
            base.clone().with_style(FontStyle::Italic).cache_key()
        );
        assert_ne!(base.cache_key(), base.clone().with_size(17.0).cache_key());
        assert_ne!(
            base.cache_key(),
            base.clone()
                .with_fallback(FontFallback::new([FontFamily::new("Noto Sans SC")]))
                .cache_key()
        );
        assert_ne!(
            base.cache_key(),
            base.clone()
                .with_line_height(LineHeight::Fixed(20.0))
                .cache_key()
        );
    }

    #[test]
    fn font_policy_tracks_fallback_order() {
        let empty = FontPolicy::new();
        assert!(empty.fallback().is_empty());
        assert_eq!(empty, FontPolicy::default());

        let fallback = FontFallback::new([
            FontFamily::new("Noto Sans SC"),
            FontFamily::new("DejaVu Sans"),
        ]);
        let policy = FontPolicy::with_fallback(fallback.clone());
        assert_eq!(policy.fallback(), &fallback);
        assert_ne!(policy, empty);
    }

    #[test]
    fn typography_style_projects_font_axes_to_legacy_text_style() {
        let style = TypographyStyle::new("DejaVu Sans")
            .with_weight(FontWeight::BOLD)
            .with_style(FontStyle::Italic)
            .with_size(21.0);
        let legacy = style.legacy_text_style();
        assert_eq!(legacy.size, Some(21.0));
        assert!(legacy.bold);
        assert!(legacy.italic);

        let normal = TypographyStyle::new("DejaVu Sans").legacy_text_style();
        assert_eq!(normal.size, None);
        assert!(!normal.bold);
        assert!(!normal.italic);
    }
}
