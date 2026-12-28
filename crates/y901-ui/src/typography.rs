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
use crate::widget::{
    ShapedLineLayout, ShapedLineMetrics, TextDirection, TextLayoutReportLookup, TextMetrics,
    TextRun, VisualCaretStop,
};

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

/// OpenType/CSS 语义的字体宽度轴（`usWidthClass`，合法范围 `1..=9`）。
///
/// 数值越小越窄，`5` 为常规宽度。该类型只表达请求的宽度类别；实际命中哪个
/// face/variation 由后端的 catalog 与 resolver 决定。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FontStretch(u16);

impl FontStretch {
    /// 最窄宽度（`1`，ultra-condensed）。
    pub const ULTRA_CONDENSED: Self = Self(1);
    /// 极窄宽度（`2`，extra-condensed）。
    pub const EXTRA_CONDENSED: Self = Self(2);
    /// 窄宽度（`3`，condensed）。
    pub const CONDENSED: Self = Self(3);
    /// 半窄宽度（`4`，semi-condensed）。
    pub const SEMI_CONDENSED: Self = Self(4);
    /// 常规宽度（`5`，normal）。
    pub const NORMAL: Self = Self(5);
    /// 半宽宽度（`6`，semi-expanded）。
    pub const SEMI_EXPANDED: Self = Self(6);
    /// 宽宽度（`7`，expanded）。
    pub const EXPANDED: Self = Self(7);
    /// 极宽宽度（`8`，extra-expanded）。
    pub const EXTRA_EXPANDED: Self = Self(8);
    /// 最宽宽度（`9`，ultra-expanded）。
    pub const ULTRA_EXPANDED: Self = Self(9);

    /// 构造合法宽度类别；`1..=9` 之外返回 `None`，不会静默钳制。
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

    pub(crate) fn retained_bytes(&self) -> usize {
        self.0
            .iter()
            .fold(std::mem::size_of_val(self.0.as_slice()), |bytes, family| {
                bytes.saturating_add(family.as_str().len())
            })
    }
}

impl From<Vec<FontFamily>> for FontFallback {
    fn from(value: Vec<FontFamily>) -> Self {
        Self(value)
    }
}

/// 受限语言标签的语法错误。
///
/// Y901 当前只承诺用于字体候选级联的受限 ASCII 子标签语法，不实现完整
/// BCP-47 canonicalization、别名映射或 likely-subtags 展开。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontLanguageParseError {
    /// 输入为空。
    Empty,
    /// 标签总字节数超过实现上限。
    TooLong,
    /// 子标签数量超过实现上限。
    TooManySubtags,
    /// 出现了空子标签（连续的 `-`、前导或尾随 `-`）。
    EmptySubtag,
    /// 子标签含非 ASCII 字符、非法字符或长度越界。
    InvalidSubtag,
}

impl fmt::Display for FontLanguageParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("language tag is empty"),
            Self::TooLong => f.write_str("language tag is too long"),
            Self::TooManySubtags => f.write_str("language tag has too many subtags"),
            Self::EmptySubtag => f.write_str("language tag contains an empty subtag"),
            Self::InvalidSubtag => f.write_str("language tag contains an invalid subtag"),
        }
    }
}

impl std::error::Error for FontLanguageParseError {}

/// 用于字体候选级联与 shaping 的受限语言标签。
///
/// 该类型只做本项目冻结的有限语法校验：ASCII 字母/数字子标签，以 `-`
/// 分隔；首个子标签必须是 ASCII 字母。ASCII 大写会规范化为小写，其他字符
/// 和结构错误显式拒绝。它不是完整 BCP-47 解析器，不处理 grandfathered
/// tags、扩展语义、别名或默认子标签推断。
///
/// 语言只影响候选顺序与 OpenType language system，不进入
/// [`FontGeneration`]、`ResolvedFaceId` 或 glyph bitmap identity。
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FontLanguage(Arc<str>);

impl FontLanguage {
    /// 单标签最大字节数。
    pub const MAX_BYTES: usize = 64;
    /// 最大子标签数量。
    pub const MAX_SUBTAGS: usize = 8;
    /// 单个子标签最大字节数。
    pub const MAX_SUBTAG_BYTES: usize = 8;

    /// 解析并规范化一个受限语言标签。
    ///
    /// 只接受 `[A-Za-z][A-Za-z0-9]*` 形式的首子标签及
    /// `[A-Za-z0-9]+` 形式的后续子标签，每个子标签 1..=8 字节、总标签
    /// 不超过 64 字节、最多 8 个子标签。ASCII 大写统一转为小写；空输入、
    /// 空子标签、非 ASCII 与超限输入返回明确错误。
    pub fn parse(value: &str) -> Result<Self, FontLanguageParseError> {
        if value.is_empty() {
            return Err(FontLanguageParseError::Empty);
        }
        if value.len() > Self::MAX_BYTES {
            return Err(FontLanguageParseError::TooLong);
        }
        if value.contains(|ch: char| !ch.is_ascii()) {
            return Err(FontLanguageParseError::InvalidSubtag);
        }

        let mut normalized = String::with_capacity(value.len());
        let mut subtags = 0usize;
        for (index, subtag) in value.split('-').enumerate() {
            if subtag.is_empty() {
                return Err(FontLanguageParseError::EmptySubtag);
            }
            if subtag.len() > Self::MAX_SUBTAG_BYTES {
                return Err(FontLanguageParseError::InvalidSubtag);
            }
            if index == 0 {
                if !subtag.chars().all(|ch| ch.is_ascii_alphabetic()) {
                    return Err(FontLanguageParseError::InvalidSubtag);
                }
            } else if !subtag.chars().all(|ch| ch.is_ascii_alphanumeric()) {
                return Err(FontLanguageParseError::InvalidSubtag);
            }
            subtags += 1;
            if subtags > Self::MAX_SUBTAGS {
                return Err(FontLanguageParseError::TooManySubtags);
            }
            if index != 0 {
                normalized.push('-');
            }
            normalized.extend(subtag.chars().map(|ch| ch.to_ascii_lowercase()));
        }
        Ok(Self(Arc::from(normalized)))
    }

    /// 规范化后的小写标签。
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        std::mem::size_of::<Self>().saturating_add(self.0.len())
    }

    /// 去掉最后一个子标签后的父标签；单子标签返回 `None`。
    ///
    /// 这里只做语法父级，不做语言别名或 likely-subtags 补全。
    pub fn parent(&self) -> Option<Self> {
        let parent = self.0.rsplit_once('-')?.0;
        Some(Self(Arc::from(parent)))
    }
}

impl fmt::Display for FontLanguage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<&str> for FontLanguage {
    type Error = FontLanguageParseError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl TryFrom<String> for FontLanguage {
    type Error = FontLanguageParseError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

/// 字体上下文级的默认 fallback 策略。
///
/// T1 只冻结数据契约：`FontContext` 持有它，并在策略变化时递增上下文
/// revision。它不代表平台字体集合，也不实现真实 fallback 选择。
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct FontPolicy {
    fallback: FontFallback,
    language_fallbacks: Vec<(FontLanguage, FontFallback)>,
}

impl FontPolicy {
    /// 空策略：不额外声明 fallback 字体。
    pub const fn new() -> Self {
        Self {
            fallback: FontFallback(Vec::new()),
            language_fallbacks: Vec::new(),
        }
    }

    /// 用给定 fallback 顺序构造策略。
    pub fn with_fallback(fallback: FontFallback) -> Self {
        Self {
            fallback,
            language_fallbacks: Vec::new(),
        }
    }

    /// 追加或替换一个语言级 fallback 列表。
    ///
    /// 空列表会删除该语言的映射，使 policy 的相等性和 revision 语义保持
    /// 规范化。语言映射只影响候选顺序，不改变 catalog 的 face 身份。
    pub fn with_language_fallback(
        mut self,
        language: FontLanguage,
        fallback: FontFallback,
    ) -> Self {
        self.set_language_fallback(language, fallback);
        self
    }

    /// 当前策略声明的 fallback 顺序。
    pub fn fallback(&self) -> &FontFallback {
        &self.fallback
    }

    /// 替换 fallback 顺序。
    pub fn set_fallback(&mut self, fallback: FontFallback) {
        self.fallback = fallback;
    }

    /// 按语言标签排序的全部语言级 fallback 映射。
    pub fn language_fallbacks(&self) -> &[(FontLanguage, FontFallback)] {
        &self.language_fallbacks
    }

    /// 精确匹配的语言级 fallback 列表。
    pub fn language_fallback(&self, language: &FontLanguage) -> Option<&FontFallback> {
        self.language_fallbacks
            .binary_search_by(|(candidate, _)| candidate.cmp(language))
            .ok()
            .map(|index| &self.language_fallbacks[index].1)
    }

    /// 设置或删除一个语言级 fallback 列表。
    pub fn set_language_fallback(&mut self, language: FontLanguage, fallback: FontFallback) {
        match self
            .language_fallbacks
            .binary_search_by(|(candidate, _)| candidate.cmp(&language))
        {
            Ok(index) if fallback.is_empty() => {
                self.language_fallbacks.remove(index);
            }
            Ok(index) => {
                self.language_fallbacks[index].1 = fallback;
            }
            Err(_) if fallback.is_empty() => {}
            Err(index) => {
                self.language_fallbacks.insert(index, (language, fallback));
            }
        }
    }

    /// 删除一个语言级 fallback 列表，返回原列表。
    pub fn remove_language_fallback(&mut self, language: &FontLanguage) -> Option<FontFallback> {
        self.language_fallbacks
            .binary_search_by(|(candidate, _)| candidate.cmp(language))
            .ok()
            .map(|index| self.language_fallbacks.remove(index).1)
    }

    /// 按 exact language → 语法父级 → ... 的顺序返回存在的 fallback 列表。
    ///
    /// 不包含全局 [`Self::fallback`]；调用方应在语言链之后追加全局 fallback。
    pub fn language_fallback_chain<'a>(
        &'a self,
        language: &FontLanguage,
    ) -> impl Iterator<Item = &'a FontFallback> + 'a {
        std::iter::successors(Some(language.clone()), |current| current.parent())
            .filter_map(move |current| self.language_fallback(&current))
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
    stretch: FontStretch,
    style: FontStyle,
    size: Option<f32>,
    fallback: FontFallback,
    language: Option<FontLanguage>,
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
            stretch: FontStretch::NORMAL,
            style: FontStyle::Normal,
            size: None,
            fallback: FontFallback::empty(),
            language: None,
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
            stretch: FontStretch::NORMAL,
            style: if style.italic {
                FontStyle::Italic
            } else {
                FontStyle::Normal
            },
            size: normalized_size(style.size),
            fallback: FontFallback::empty(),
            language: None,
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

    /// 设置 OpenType 宽度轴（`usWidthClass`）。
    pub fn with_stretch(mut self, stretch: FontStretch) -> Self {
        self.stretch = stretch;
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

    /// 设置用于 fallback 候选与 OpenType shaping 的语言标签。
    pub fn with_language(mut self, language: FontLanguage) -> Self {
        self.language = Some(language);
        self
    }

    /// 清除语言标签，恢复 language-neutral shaping。
    pub fn without_language(mut self) -> Self {
        self.language = None;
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

    /// 请求的 OpenType 宽度轴。
    pub fn stretch(&self) -> FontStretch {
        self.stretch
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

    /// 用于字体候选与 shaping 的语言标签。
    pub fn language(&self) -> Option<&FontLanguage> {
        self.language.as_ref()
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
            stretch: self.stretch,
            style: self.style,
            size_bits: self.size.map(f32::to_bits),
            fallback: self.fallback.clone(),
            language: self.language.clone(),
            line_height_bits: line_height_key_bits(self.line_height),
        }
    }
}

/// 可哈希的 Typography 样式身份（仅 crate 内缓存使用）。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct TypographyStyleKey {
    family: FontFamily,
    weight: FontWeight,
    stretch: FontStretch,
    style: FontStyle,
    size_bits: Option<u32>,
    fallback: FontFallback,
    language: Option<FontLanguage>,
    line_height_bits: u64,
}

impl TypographyStyleKey {
    pub(crate) fn retained_bytes(&self) -> usize {
        let mut bytes = std::mem::size_of::<Self>()
            .saturating_add(self.family.as_str().len())
            .saturating_add(self.fallback.retained_bytes());
        if let Some(language) = &self.language {
            bytes = bytes.saturating_add(language.retained_bytes());
        }
        bytes
    }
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

/// 把 [`TextMetrics`] 的每次查询绑定到显式 [`TypographyStyle`] 的视图。
///
/// **框架内部接线用**：opt-in styled 控件通过它把同一个 [`TextMetrics`]
/// 后端按 [`TypographyStyle`] 重新解释，使度量、shaping、光标与绘制读取
/// 完全相同的 family / weight / style / fallback / language 身份。未覆盖
/// styled hooks 的后端按 legacy 投影继续工作；该视图不改变任何既有控件的
/// 默认路径。
#[doc(hidden)]
pub struct TypographyMetrics<'a, M: TextMetrics + ?Sized> {
    inner: &'a M,
    style: &'a TypographyStyle,
}

impl<'a, M: TextMetrics + ?Sized> TypographyMetrics<'a, M> {
    /// 把 `inner` 的每次文本查询绑定到 `style`。
    #[doc(hidden)]
    pub fn new(inner: &'a M, style: &'a TypographyStyle) -> Self {
        Self { inner, style }
    }
}

impl<M: TextMetrics + ?Sized> TextMetrics for TypographyMetrics<'_, M> {
    fn measure_text(&self, text: &str, _style: &TextStyle) -> crate::geometry::Size {
        self.inner.measure_text_styled(text, self.style)
    }

    fn shaped_line(&self, text: &str, _style: &TextStyle) -> Option<ShapedLineMetrics> {
        self.inner.shaped_line_styled(text, self.style)
    }

    fn shaped_line_directional(
        &self,
        text: &str,
        _style: &TextStyle,
        direction: TextDirection,
    ) -> Option<ShapedLineMetrics> {
        self.inner
            .shaped_line_directional_styled(text, self.style, direction)
    }

    fn shaped_line_full(&self, text: &str, _style: &TextStyle) -> Option<ShapedLineLayout> {
        self.inner
            .shaped_line_full_directional_styled(text, self.style, TextDirection::Auto)
    }

    fn shaped_line_full_directional(
        &self,
        text: &str,
        _style: &TextStyle,
        direction: TextDirection,
    ) -> Option<ShapedLineLayout> {
        self.inner
            .shaped_line_full_directional_styled(text, self.style, direction)
    }

    fn shaped_layout_report(&self, text: &str, _style: &TextStyle) -> TextLayoutReportLookup {
        self.inner
            .shaped_layout_report_directional_styled(text, self.style, TextDirection::Auto)
    }

    fn shaped_layout_report_directional(
        &self,
        text: &str,
        _style: &TextStyle,
        direction: TextDirection,
    ) -> TextLayoutReportLookup {
        self.inner
            .shaped_layout_report_directional_styled(text, self.style, direction)
    }

    fn shaped_line_full_with_runs(
        &self,
        text: &str,
        _style: &TextStyle,
        runs: &[TextRun],
    ) -> Option<(ShapedLineLayout, Vec<VisualCaretStop>)> {
        self.inner
            .shaped_line_full_with_runs_styled(text, self.style, runs)
    }

    fn shaping_fail_closed(&self) -> bool {
        self.inner.shaping_fail_closed()
    }

    fn caret_x(&self, text: &str, offset: usize, _style: &TextStyle) -> f32 {
        self.inner.caret_x_styled(text, offset, self.style)
    }

    fn caret_offset(&self, text: &str, x: f32, _style: &TextStyle) -> usize {
        self.inner.caret_offset_styled(text, x, self.style)
    }

    fn line_height(&self, _style: &TextStyle) -> f32 {
        self.inner.line_height_styled(self.style)
    }

    fn baseline_offset(&self, _style: &TextStyle) -> f32 {
        self.inner.baseline_offset_styled(self.style)
    }

    fn ink_bounds(&self, _style: &TextStyle) -> (f32, f32) {
        self.inner.ink_bounds_styled(self.style)
    }

    fn scale(&self) -> f32 {
        self.inner.scale()
    }

    fn theme_tokens(&self) -> crate::theme::ThemeTokens {
        self.inner.theme_tokens()
    }

    fn font_revision(&self) -> u64 {
        self.inner.font_revision()
    }

    fn font_generation(&self) -> FontGeneration {
        self.inner.font_generation()
    }

    fn font_metrics(&self, _style: &TextStyle) -> FontMetrics {
        self.inner.font_metrics_styled(self.style)
    }

    fn line_font_metrics(&self, text: &str, _style: &TextStyle) -> FontMetrics {
        self.inner
            .line_font_metrics_directional_styled(text, self.style, TextDirection::Auto)
    }

    fn line_font_metrics_directional(
        &self,
        text: &str,
        _style: &TextStyle,
        direction: TextDirection,
    ) -> FontMetrics {
        self.inner
            .line_font_metrics_directional_styled(text, self.style, direction)
    }

    fn line_font_metrics_with_runs(
        &self,
        text: &str,
        _style: &TextStyle,
        runs: &[TextRun],
    ) -> FontMetrics {
        self.inner
            .line_font_metrics_with_runs_styled(text, self.style, runs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Color;
    use std::hash::Hasher;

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
    fn font_stretch_accepts_only_opentype_width_classes() {
        assert_eq!(FontStretch::new(0), None);
        assert_eq!(FontStretch::new(10), None);
        for class in 1..=9 {
            assert_eq!(FontStretch::new(class).map(FontStretch::get), Some(class));
        }
        assert_eq!(FontStretch::default(), FontStretch::NORMAL);
        assert_eq!(FontStretch::NORMAL.get(), 5);
        assert_eq!(FontStretch::CONDENSED.get(), 3);
        assert_eq!(FontStretch::ULTRA_EXPANDED.get(), 9);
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
        assert_eq!(style.stretch(), FontStretch::NORMAL);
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
        assert_ne!(
            base.cache_key(),
            base.clone()
                .with_stretch(FontStretch::CONDENSED)
                .cache_key()
        );
        assert_eq!(
            base.clone().with_stretch(FontStretch::CONDENSED).stretch(),
            FontStretch::CONDENSED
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
    fn font_language_normalizes_and_rejects_invalid_syntax() {
        let language = FontLanguage::parse("ZH-Hant-HK").expect("valid language");
        assert_eq!(language.as_str(), "zh-hant-hk");
        assert_eq!(language.to_string(), "zh-hant-hk");
        assert_eq!(
            language.parent().as_ref().map(FontLanguage::as_str),
            Some("zh-hant")
        );
        assert_eq!(
            language
                .parent()
                .and_then(|parent| parent.parent())
                .as_ref()
                .map(FontLanguage::as_str),
            Some("zh")
        );
        assert_eq!(
            FontLanguage::parse("zh").expect("single subtag").parent(),
            None
        );

        for (input, expected) in [
            ("", FontLanguageParseError::Empty),
            ("en--us", FontLanguageParseError::EmptySubtag),
            ("-en", FontLanguageParseError::EmptySubtag),
            ("en-", FontLanguageParseError::EmptySubtag),
            ("1n", FontLanguageParseError::InvalidSubtag),
            ("en_us", FontLanguageParseError::InvalidSubtag),
            ("é", FontLanguageParseError::InvalidSubtag),
            ("abcdefghi", FontLanguageParseError::InvalidSubtag),
        ] {
            assert_eq!(FontLanguage::parse(input), Err(expected), "{input:?}");
        }
        assert_eq!(
            FontLanguage::parse(&"a".repeat(FontLanguage::MAX_BYTES + 1)),
            Err(FontLanguageParseError::TooLong)
        );
        let too_many = std::iter::repeat_n("a", FontLanguage::MAX_SUBTAGS + 1)
            .collect::<Vec<_>>()
            .join("-");
        assert_eq!(
            FontLanguage::parse(&too_many),
            Err(FontLanguageParseError::TooManySubtags)
        );
    }

    #[test]
    fn font_policy_language_chain_is_exact_then_parent_and_participates_in_eq_hash() {
        let global = FontFallback::new([FontFamily::new("Global")]);
        let zh = FontFallback::new([FontFamily::new("Noto Sans SC")]);
        let zh_hant = FontFallback::new([FontFamily::new("Noto Sans TC")]);
        let language = FontLanguage::parse("zh-Hant-HK").expect("language");
        let policy = FontPolicy::with_fallback(global)
            .with_language_fallback(FontLanguage::parse("zh").expect("zh"), zh.clone())
            .with_language_fallback(
                FontLanguage::parse("zh-hant").expect("zh-hant"),
                zh_hant.clone(),
            );

        assert_eq!(
            policy
                .language_fallback_chain(&language)
                .map(FontFallback::families)
                .collect::<Vec<_>>(),
            vec![zh_hant.families(), zh.families()]
        );
        assert_eq!(
            policy.language_fallbacks(),
            &[
                (FontLanguage::parse("zh").expect("zh"), zh.clone()),
                (FontLanguage::parse("zh-hant").expect("zh-hant"), zh_hant),
            ]
        );

        let mut hash = std::collections::hash_map::DefaultHasher::new();
        std::hash::Hash::hash(&policy, &mut hash);
        let mut same_hash = std::collections::hash_map::DefaultHasher::new();
        std::hash::Hash::hash(&policy.clone(), &mut same_hash);
        assert_eq!(hash.finish(), same_hash.finish());

        let without_zh = policy.clone().with_language_fallback(
            FontLanguage::parse("zh").expect("zh"),
            FontFallback::empty(),
        );
        assert_ne!(policy, without_zh);
        assert!(without_zh
            .language_fallback(&FontLanguage::parse("zh").expect("zh"))
            .is_none());
        assert_eq!(
            without_zh
                .language_fallback_chain(&language)
                .map(FontFallback::families)
                .collect::<Vec<_>>(),
            vec![FontFallback::new([FontFamily::new("Noto Sans TC")]).families()]
        );

        let mut removed = policy.clone();
        assert_eq!(
            removed.remove_language_fallback(&FontLanguage::parse("zh").expect("zh")),
            Some(zh)
        );
        assert!(removed
            .language_fallback(&FontLanguage::parse("zh").expect("zh"))
            .is_none());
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

    #[test]
    fn typography_language_is_part_of_the_layout_cache_identity() {
        let base = TypographyStyle::new("DejaVu Sans").with_size(16.0);
        let english = base
            .clone()
            .with_language(FontLanguage::parse("en").expect("en"));
        let turkish = base
            .clone()
            .with_language(FontLanguage::parse("tr").expect("tr"));

        assert_eq!(base.language(), None);
        assert_eq!(english.language().map(FontLanguage::as_str), Some("en"));
        assert_ne!(base.cache_key(), english.cache_key());
        assert_ne!(english.cache_key(), turkish.cache_key());
        assert_eq!(
            english.clone().without_language().cache_key(),
            base.cache_key()
        );
        assert_eq!(english, english.clone());
    }
}
