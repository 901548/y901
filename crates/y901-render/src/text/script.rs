//! 复杂脚本与书写方向属性（shaping 门控、fallback 与 OpenType 能力共用）。
//!
//! 本模块是脚本级属性的单一事实来源，集中维护 layout 门控、font fallback
//! 与序列探针共用的分类，避免各方维护会漂移的 `short_name()` 白名单：
//!
//! * 水平 RTL 脚本（Unicode 18 `DerivedBidiClass` 中存在 R/AL/AN 且无 L）；
//! * Unicode 18 `ArabicShaping` 中实际具备 D/R/L 连接类型的 joining 脚本；
//! * 保守的 Brahmic / 东南亚 fallback 上下文分组；
//! * 需要上下文 OpenType layout / 序列探针的复杂脚本。
//!
//! 最终 Bidi 方向仍由 `unicode-bidi` 按实际文本与段落方向决定；这里的 RTL
//! 属性用于 shaping 门控、序列探针上下文与保守回退分类。

use unicode_script::{Script, UnicodeScript};

const RTL: u8 = 1 << 0;
const JOINING: u8 = 1 << 1;
const INDIC_CONTEXT: u8 = 1 << 2;
const COMPLEX_LAYOUT: u8 = 1 << 3;

/// 脚本级 shaping/fallback 属性快照。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ScriptProperties {
    /// 该脚本通常水平从右向左书写（Mongolian/Phags_Pa 不在此列）。
    pub(crate) rtl: bool,
    /// Unicode 18 中具有连接（Joining_Type D/R/L）行为的脚本。
    pub(crate) joining: bool,
    /// 保守的 Brahmic/东南亚 fallback 同脚本分组集合。
    pub(crate) indic_context: bool,
    /// 单个基字符也可能依赖上下文 shaping / OpenType layout 的复杂脚本。
    pub(crate) complex_layout: bool,
}

/// 返回脚本属性表的单一入口。
///
/// 每个具体脚本只出现在一个 match 分支中，所有分类谓词都从这里派生，避免
/// 方向、joining 与复杂脚本列表彼此漂移。未列出的简单 LTR 脚本全部为 false。
pub(crate) const fn script_properties(script: Script) -> ScriptProperties {
    use Script::*;
    let flags = match script {
        // Unicode 18 ArabicShaping 中具备 D/R/L 连接类型且水平 RTL 的脚本。
        Arabic | Syriac | Nko | Adlam | Hanifi_Rohingya | Mandaic | Manichaean | Chorasmian
        | Old_Uyghur | Psalter_Pahlavi | Sogdian => RTL | JOINING | COMPLEX_LAYOUT,

        // 具备 Unicode 连接属性，但不是水平 RTL（竖排/特殊方向由调用方决定）。
        Mongolian | Phags_Pa => JOINING | COMPLEX_LAYOUT,

        // 不参与连接，但有脚本级 shaping / 组合记号布局需求，保持原有复杂判定。
        Hebrew | Samaritan | Mende_Kikakui => RTL | COMPLEX_LAYOUT,

        // 水平 RTL，但 Unicode 18 没有连接属性，也无上下文布局探针需求。
        // Thaana/Hebrew 等仍由 RTL 标志进入 shaped 路径，但不混入 joining 集合。
        Avestan
        | Cypriot
        | Elymaic
        | Garay
        | Hatran
        | Imperial_Aramaic
        | Inscriptional_Pahlavi
        | Inscriptional_Parthian
        | Lydian
        | Meroitic_Cursive
        | Meroitic_Hieroglyphs
        | Nabataean
        | Old_Hungarian
        | Old_North_Arabian
        | Old_Sogdian
        | Old_South_Arabian
        | Old_Turkic
        | Palmyrene
        | Phoenician
        | Sidetic
        | Thaana
        | Yezidi => RTL,

        // 需要上下文重排/连字/依附元音的 Brahmic、东南亚及相关脚本。
        // 该集合用于 fallback 的保守同脚本分组与复杂序列探针。
        Ahom | Balinese | Batak | Bengali | Bhaiksuki | Brahmi | Buginese | Buhid | Chakma
        | Cham | Devanagari | Dives_Akuru | Dogra | Grantha | Gujarati | Gunjala_Gondi
        | Gurmukhi | Gurung_Khema | Hanunoo | Javanese | Kaithi | Kannada | Kawi | Kayah_Li
        | Khmer | Khojki | Khudawadi | Kirat_Rai | Lao | Lepcha | Limbu | Mahajani | Makasar
        | Malayalam | Marchen | Masaram_Gondi | Meetei_Mayek | Modi | Multani | Myanmar
        | Nag_Mundari | Nandinagari | Newa | New_Tai_Lue | Ol_Onal | Oriya | Rejang
        | Saurashtra | Sharada | Siddham | Sinhala | Sora_Sompeng | Soyombo | Sundanese
        | Sunuwar | Syloti_Nagri | Tagalog | Tagbanwa | Tai_Le | Tai_Tham | Tai_Viet | Tai_Yo
        | Takri | Tamil | Tangsa | Telugu | Thai | Tibetan | Tirhuta | Tulu_Tigalari
        | Zanabazar_Square => INDIC_CONTEXT | COMPLEX_LAYOUT,

        // Kharoshthi 同时是水平 RTL 与 Brahmic（Invisible Stacker）脚本。
        Kharoshthi => RTL | INDIC_CONTEXT | COMPLEX_LAYOUT,

        _ => 0,
    };
    ScriptProperties {
        rtl: flags & RTL != 0,
        joining: flags & JOINING != 0,
        indic_context: flags & INDIC_CONTEXT != 0,
        complex_layout: flags & COMPLEX_LAYOUT != 0,
    }
}

/// 是否是具体脚本（排除 Common / Inherited / Unknown）。
pub(crate) fn is_strong_script(script: Script) -> bool {
    !matches!(script, Script::Common | Script::Inherited | Script::Unknown)
}

/// 文本中第一个具体脚本；Common/Inherited/Unknown 不参与决定。
pub(crate) fn dominant_script(text: &str) -> Option<Script> {
    text.chars()
        .map(|ch| ch.script())
        .find(|script| is_strong_script(*script))
}

/// 是否使用 Unicode 连接（joining）机制。
///
/// Mongolian/Phags_Pa 属于连接脚本，但水平方向不是 RTL，因此与方向判定分开。
pub(crate) fn is_joining_script(script: Script) -> bool {
    script_properties(script).joining
}

/// 是否属于需要上下文重排/连字/依附元音的 Brahmic 及东南亚脚本集合。
pub(crate) fn is_indic_script(script: Script) -> bool {
    script_properties(script).indic_context
}

/// 是否通常水平从右向左书写（用于 shaping 门控与探针的显式方向）。
pub(crate) fn is_rtl_script(script: Script) -> bool {
    script_properties(script).rtl
}

/// 是否属于单个基字符也可能依赖上下文 shaping 的复杂脚本。
pub(crate) fn is_complex_script(script: Script) -> bool {
    script_properties(script).complex_layout
}

/// 该脚本是否需要进入 shaped 路径。
///
/// 复杂布局脚本需要上下文 shaping；任何水平 RTL 脚本即使不连接也必须经
/// Bidi 与视觉重排，不能退回逐字符 LTR cell 路径。
pub(crate) fn requires_shaping_script(script: Script) -> bool {
    is_rtl_script(script) || is_complex_script(script)
}

/// 构造单字符上下文探针时使用的高覆盖代表字符。
///
/// 探针只会使用当前字体面在 cmap 中实际覆盖的参考字符，因此这里的列表只
/// 是候选提示，不代表字体必须覆盖全部条目。
#[cfg(feature = "shaping")]
pub(crate) fn probe_seeds(script: Script) -> &'static [char] {
    match script {
        Script::Arabic => &['\u{0628}', '\u{0645}', '\u{064A}'],
        Script::Syriac => &['\u{0710}', '\u{0712}'],
        Script::Nko => &['\u{07CA}', '\u{07CB}'],
        Script::Adlam => &['\u{1E900}', '\u{1E901}'],
        Script::Hanifi_Rohingya => &['\u{10D00}', '\u{10D01}'],
        Script::Mandaic => &['\u{0840}', '\u{0841}'],
        Script::Manichaean => &['\u{10AC0}', '\u{10AC1}'],
        Script::Chorasmian => &['\u{10FB0}', '\u{10FB1}'],
        Script::Old_Uyghur => &['\u{10F70}', '\u{10F71}'],
        Script::Psalter_Pahlavi => &['\u{10B80}', '\u{10B81}'],
        Script::Sogdian => &['\u{10F30}', '\u{10F31}'],
        Script::Mongolian => &['\u{1820}', '\u{1821}'],
        Script::Phags_Pa => &['\u{A840}', '\u{A841}'],
        Script::Ahom => &['\u{11700}', '\u{11701}'],
        Script::Balinese => &['\u{1B13}', '\u{1B14}'],
        Script::Batak => &['\u{1BC0}', '\u{1BC1}'],
        Script::Bengali => &['\u{0995}', '\u{09B0}'],
        Script::Bhaiksuki => &['\u{11C00}', '\u{11C01}'],
        Script::Brahmi => &['\u{11005}', '\u{11006}'],
        Script::Buginese => &['\u{1A00}', '\u{1A01}'],
        Script::Buhid => &['\u{1740}', '\u{1741}'],
        Script::Chakma => &['\u{11103}', '\u{11104}'],
        Script::Cham => &['\u{AA00}', '\u{AA01}'],
        Script::Devanagari => &['\u{0915}', '\u{0937}'],
        Script::Dives_Akuru => &['\u{11900}', '\u{11901}'],
        Script::Dogra => &['\u{11800}', '\u{11801}'],
        Script::Grantha => &['\u{11305}', '\u{11306}'],
        Script::Gujarati => &['\u{0A95}', '\u{0AB0}'],
        Script::Gunjala_Gondi => &['\u{11D60}', '\u{11D61}'],
        Script::Gurmukhi => &['\u{0A15}', '\u{0A30}'],
        Script::Gurung_Khema => &['\u{16100}', '\u{16101}'],
        Script::Hanunoo => &['\u{1720}', '\u{1721}'],
        Script::Javanese => &['\u{A984}', '\u{A985}'],
        Script::Kaithi => &['\u{11083}', '\u{11084}'],
        Script::Kannada => &['\u{0C95}', '\u{0CB0}'],
        Script::Kawi => &['\u{11F04}', '\u{11F12}'],
        Script::Kayah_Li => &['\u{A90A}', '\u{A90B}'],
        Script::Kharoshthi => &['\u{10A00}', '\u{10A01}'],
        Script::Khmer => &['\u{1780}', '\u{1781}'],
        Script::Khojki => &['\u{11200}', '\u{11201}'],
        Script::Khudawadi => &['\u{112B0}', '\u{112B1}'],
        Script::Kirat_Rai => &['\u{16D43}', '\u{16D44}'],
        Script::Lao => &['\u{0E81}', '\u{0EB1}'],
        Script::Lepcha => &['\u{1C00}', '\u{1C01}'],
        Script::Limbu => &['\u{1901}', '\u{1902}'],
        Script::Mahajani => &['\u{11150}', '\u{11151}'],
        Script::Makasar => &['\u{11EE0}', '\u{11EE1}'],
        Script::Malayalam => &['\u{0D15}', '\u{0D30}'],
        Script::Marchen => &['\u{11C72}', '\u{11C73}'],
        Script::Masaram_Gondi => &['\u{11D00}', '\u{11D01}'],
        Script::Meetei_Mayek => &['\u{AAE0}', '\u{AAE1}'],
        Script::Modi => &['\u{11600}', '\u{11601}'],
        Script::Multani => &['\u{11280}', '\u{11281}'],
        Script::Thai => &['\u{0E01}', '\u{0E31}'],
        Script::Tibetan => &['\u{0F40}', '\u{0F72}'],
        Script::Myanmar => &['\u{1000}', '\u{1031}'],
        Script::Nag_Mundari => &['\u{1E4D0}', '\u{1E4D1}'],
        Script::Nandinagari => &['\u{119A0}', '\u{119A1}'],
        Script::Newa => &['\u{11400}', '\u{11401}'],
        Script::New_Tai_Lue => &['\u{1980}', '\u{1981}'],
        Script::Ol_Onal => &['\u{1E5D0}', '\u{1E5D1}'],
        Script::Oriya => &['\u{0B15}', '\u{0B30}'],
        Script::Rejang => &['\u{A930}', '\u{A931}'],
        Script::Saurashtra => &['\u{A882}', '\u{A883}'],
        Script::Sharada => &['\u{11183}', '\u{11184}'],
        Script::Siddham => &['\u{11580}', '\u{11581}'],
        Script::Sinhala => &['\u{0D9A}', '\u{0DBB}'],
        Script::Sora_Sompeng => &['\u{110D0}', '\u{110D1}'],
        Script::Soyombo => &['\u{11A50}', '\u{11A5C}'],
        Script::Sundanese => &['\u{1B83}', '\u{1B84}'],
        Script::Sunuwar => &['\u{11BC0}', '\u{11BC1}'],
        Script::Syloti_Nagri => &['\u{A800}', '\u{A801}'],
        Script::Tagalog => &['\u{1700}', '\u{1701}'],
        Script::Tagbanwa => &['\u{1760}', '\u{1761}'],
        Script::Tai_Le => &['\u{1950}', '\u{1951}'],
        Script::Tai_Tham => &['\u{1A20}', '\u{1A21}'],
        Script::Tai_Viet => &['\u{AA80}', '\u{AA81}'],
        Script::Tai_Yo => &['\u{1E6C0}', '\u{1E6C1}'],
        Script::Takri => &['\u{11680}', '\u{11681}'],
        Script::Tamil => &['\u{0B95}', '\u{0BB0}'],
        Script::Tangsa => &['\u{16A70}', '\u{16A71}'],
        Script::Telugu => &['\u{0C15}', '\u{0C30}'],
        Script::Tirhuta => &['\u{11481}', '\u{11482}'],
        Script::Tulu_Tigalari => &['\u{11390}', '\u{11391}'],
        Script::Zanabazar_Square => &['\u{11A00}', '\u{11A0B}'],
        _ => &[],
    }
}

/// 构造 Indic 连字/半形探针时使用的 virama（或等价连接符）。
#[cfg(feature = "shaping")]
pub(crate) fn probe_virama(script: Script) -> Option<char> {
    match script {
        Script::Devanagari => Some('\u{094D}'),
        Script::Bengali => Some('\u{09CD}'),
        Script::Gurmukhi => Some('\u{0A4D}'),
        Script::Gujarati => Some('\u{0ACD}'),
        Script::Oriya => Some('\u{0B4D}'),
        Script::Tamil => Some('\u{0BCD}'),
        Script::Telugu => Some('\u{0C4D}'),
        Script::Kannada => Some('\u{0CCD}'),
        Script::Malayalam => Some('\u{0D4D}'),
        Script::Sinhala => Some('\u{0DCA}'),
        Script::Myanmar => Some('\u{1039}'),
        Script::Khmer => Some('\u{17D2}'),
        Script::Tibetan => Some('\u{0F84}'),
        Script::Ahom => Some('\u{1172B}'),
        Script::Balinese => Some('\u{1B44}'),
        Script::Bhaiksuki => Some('\u{11C3F}'),
        Script::Brahmi => Some('\u{11046}'),
        Script::Chakma => Some('\u{11133}'),
        Script::Dives_Akuru => Some('\u{1193E}'),
        Script::Dogra => Some('\u{11839}'),
        Script::Grantha => Some('\u{1134D}'),
        Script::Gunjala_Gondi => Some('\u{11D97}'),
        Script::Hanunoo => Some('\u{1734}'),
        Script::Javanese => Some('\u{A9C0}'),
        Script::Kaithi => Some('\u{110B9}'),
        Script::Kawi => Some('\u{11F42}'),
        Script::Kharoshthi => Some('\u{10A3F}'),
        Script::Khojki => Some('\u{11235}'),
        Script::Khudawadi => Some('\u{112EA}'),
        Script::Masaram_Gondi => Some('\u{11D45}'),
        Script::Meetei_Mayek => Some('\u{AAF6}'),
        Script::Modi => Some('\u{1163F}'),
        Script::Nandinagari => Some('\u{119E0}'),
        Script::Newa => Some('\u{11442}'),
        Script::Rejang => Some('\u{A953}'),
        Script::Saurashtra => Some('\u{A8C4}'),
        Script::Sharada => Some('\u{111C0}'),
        Script::Siddham => Some('\u{115BF}'),
        Script::Soyombo => Some('\u{11A99}'),
        Script::Sundanese => Some('\u{1BAB}'),
        Script::Syloti_Nagri => Some('\u{A806}'),
        Script::Tagalog => Some('\u{1714}'),
        Script::Tai_Tham => Some('\u{1A60}'),
        Script::Takri => Some('\u{116B6}'),
        Script::Tirhuta => Some('\u{114C2}'),
        Script::Zanabazar_Square => Some('\u{11A34}'),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RTL_SCRIPTS: &[Script] = &[
        Script::Adlam,
        Script::Arabic,
        Script::Avestan,
        Script::Chorasmian,
        Script::Cypriot,
        Script::Elymaic,
        Script::Garay,
        Script::Hanifi_Rohingya,
        Script::Hatran,
        Script::Hebrew,
        Script::Imperial_Aramaic,
        Script::Inscriptional_Pahlavi,
        Script::Inscriptional_Parthian,
        Script::Kharoshthi,
        Script::Lydian,
        Script::Mandaic,
        Script::Manichaean,
        Script::Mende_Kikakui,
        Script::Meroitic_Cursive,
        Script::Meroitic_Hieroglyphs,
        Script::Nabataean,
        Script::Nko,
        Script::Old_Hungarian,
        Script::Old_North_Arabian,
        Script::Old_Sogdian,
        Script::Old_South_Arabian,
        Script::Old_Turkic,
        Script::Old_Uyghur,
        Script::Palmyrene,
        Script::Phoenician,
        Script::Psalter_Pahlavi,
        Script::Samaritan,
        Script::Sidetic,
        Script::Sogdian,
        Script::Syriac,
        Script::Thaana,
        Script::Yezidi,
    ];

    const JOINING_SCRIPTS: &[Script] = &[
        Script::Adlam,
        Script::Arabic,
        Script::Chorasmian,
        Script::Hanifi_Rohingya,
        Script::Mandaic,
        Script::Manichaean,
        Script::Mongolian,
        Script::Nko,
        Script::Old_Uyghur,
        Script::Phags_Pa,
        Script::Psalter_Pahlavi,
        Script::Sogdian,
        Script::Syriac,
    ];

    #[test]
    fn rtl_table_matches_unicode_18_and_requires_shaping() {
        for script in RTL_SCRIPTS {
            let properties = script_properties(*script);
            assert!(properties.rtl, "{script:?}");
            assert!(is_rtl_script(*script), "{script:?}");
            assert!(requires_shaping_script(*script), "{script:?}");
        }
        for script in [
            Script::Latin,
            Script::Greek,
            Script::Cyrillic,
            Script::Han,
            Script::Hiragana,
            Script::Katakana,
            Script::Devanagari,
            Script::Thai,
            Script::Mongolian,
            Script::Phags_Pa,
            Script::Tifinagh,
        ] {
            assert!(!is_rtl_script(script), "{script:?}");
        }
    }

    #[test]
    fn joining_table_matches_unicode_18_and_is_never_confused_with_rtl_only() {
        for script in JOINING_SCRIPTS {
            let properties = script_properties(*script);
            assert!(properties.joining, "{script:?}");
            assert!(properties.complex_layout, "{script:?}");
            assert!(requires_shaping_script(*script), "{script:?}");
        }
        for script in [
            Script::Thaana,
            Script::Hebrew,
            Script::Elymaic,
            Script::Garay,
            Script::Hatran,
            Script::Kharoshthi,
            Script::Nabataean,
            Script::Old_Sogdian,
        ] {
            assert!(!is_joining_script(script), "{script:?}");
        }
        assert!(is_joining_script(Script::Mongolian));
        assert!(!is_rtl_script(Script::Mongolian));
        assert!(is_joining_script(Script::Phags_Pa));
        assert!(!is_rtl_script(Script::Phags_Pa));
    }

    #[test]
    fn derived_predicates_always_agree_with_the_properties_table() {
        let extras = [
            Script::Latin,
            Script::Han,
            Script::Devanagari,
            Script::Bengali,
            Script::Thai,
            Script::Khmer,
            Script::Tagalog,
            Script::Tagbanwa,
            Script::Kharoshthi,
            Script::Zanabazar_Square,
            Script::Common,
            Script::Inherited,
            Script::Unknown,
        ];
        let scripts = RTL_SCRIPTS
            .iter()
            .chain(JOINING_SCRIPTS.iter())
            .chain(extras.iter());
        for &script in scripts {
            let properties = script_properties(script);
            assert_eq!(is_rtl_script(script), properties.rtl, "{script:?}");
            assert_eq!(is_joining_script(script), properties.joining, "{script:?}");
            assert_eq!(
                is_indic_script(script),
                properties.indic_context,
                "{script:?}"
            );
            assert_eq!(
                is_complex_script(script),
                properties.complex_layout,
                "{script:?}"
            );
            assert_eq!(
                requires_shaping_script(script),
                properties.rtl || properties.complex_layout,
                "{script:?}"
            );
            if properties.joining || properties.indic_context {
                assert!(properties.complex_layout, "{script:?}");
            }
        }
    }

    #[test]
    fn joining_and_indic_tables_cover_extended_scripts() {
        for script in [
            Script::Arabic,
            Script::Syriac,
            Script::Mongolian,
            Script::Adlam,
            Script::Hanifi_Rohingya,
            Script::Sogdian,
            Script::Old_Uyghur,
        ] {
            assert!(is_joining_script(script), "{script:?}");
            assert!(is_complex_script(script), "{script:?}");
        }
        for script in [
            Script::Devanagari,
            Script::Bengali,
            Script::Kawi,
            Script::Nag_Mundari,
            Script::Tulu_Tigalari,
            Script::Gurung_Khema,
            Script::Ol_Onal,
            Script::Tagalog,
            Script::Tagbanwa,
            Script::Kharoshthi,
            Script::Zanabazar_Square,
            Script::Thai,
            Script::Khmer,
        ] {
            assert!(is_indic_script(script), "{script:?}");
            assert!(is_complex_script(script), "{script:?}");
        }
    }

    #[test]
    fn mongolian_is_joining_but_not_horizontal_rtl() {
        assert!(is_joining_script(Script::Mongolian));
        assert!(!is_rtl_script(Script::Mongolian));
        assert!(!is_rtl_script(Script::Phags_Pa));
        assert!(is_rtl_script(Script::Arabic));
        assert!(is_rtl_script(Script::Hebrew));
    }

    #[test]
    fn latin_cjk_and_common_are_not_complex() {
        for script in [
            Script::Latin,
            Script::Han,
            Script::Hiragana,
            Script::Katakana,
            Script::Common,
            Script::Inherited,
            Script::Unknown,
        ] {
            assert!(!is_complex_script(script), "{script:?}");
            assert!(!is_rtl_script(script), "{script:?}");
            assert!(!is_joining_script(script), "{script:?}");
            assert!(!requires_shaping_script(script), "{script:?}");
        }
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn probe_tables_cover_every_joining_and_indic_complex_script() {
        const COMPLEX_SCRIPTS: &[Script] = &[
            Script::Ahom,
            Script::Balinese,
            Script::Batak,
            Script::Bengali,
            Script::Bhaiksuki,
            Script::Brahmi,
            Script::Buginese,
            Script::Buhid,
            Script::Chakma,
            Script::Cham,
            Script::Devanagari,
            Script::Dives_Akuru,
            Script::Dogra,
            Script::Grantha,
            Script::Gujarati,
            Script::Gunjala_Gondi,
            Script::Gurmukhi,
            Script::Gurung_Khema,
            Script::Hanunoo,
            Script::Javanese,
            Script::Kaithi,
            Script::Kannada,
            Script::Kawi,
            Script::Kayah_Li,
            Script::Khmer,
            Script::Khojki,
            Script::Khudawadi,
            Script::Kirat_Rai,
            Script::Lao,
            Script::Lepcha,
            Script::Limbu,
            Script::Mahajani,
            Script::Makasar,
            Script::Malayalam,
            Script::Marchen,
            Script::Masaram_Gondi,
            Script::Meetei_Mayek,
            Script::Modi,
            Script::Multani,
            Script::Myanmar,
            Script::Nag_Mundari,
            Script::Nandinagari,
            Script::Newa,
            Script::New_Tai_Lue,
            Script::Ol_Onal,
            Script::Oriya,
            Script::Rejang,
            Script::Saurashtra,
            Script::Sharada,
            Script::Siddham,
            Script::Sinhala,
            Script::Sora_Sompeng,
            Script::Soyombo,
            Script::Sundanese,
            Script::Sunuwar,
            Script::Syloti_Nagri,
            Script::Tagalog,
            Script::Tagbanwa,
            Script::Tai_Le,
            Script::Tai_Tham,
            Script::Tai_Viet,
            Script::Tai_Yo,
            Script::Takri,
            Script::Tamil,
            Script::Tangsa,
            Script::Telugu,
            Script::Thai,
            Script::Tibetan,
            Script::Tirhuta,
            Script::Tulu_Tigalari,
            Script::Zanabazar_Square,
            Script::Kharoshthi,
            Script::Arabic,
            Script::Syriac,
            Script::Nko,
            Script::Adlam,
            Script::Hanifi_Rohingya,
            Script::Mandaic,
            Script::Manichaean,
            Script::Chorasmian,
            Script::Old_Uyghur,
            Script::Psalter_Pahlavi,
            Script::Sogdian,
            Script::Mongolian,
            Script::Phags_Pa,
        ];
        for &script in COMPLEX_SCRIPTS {
            assert!(is_complex_script(script), "{script:?}");
            assert!(requires_shaping_script(script), "{script:?}");
            assert!(
                is_joining_script(script) || is_indic_script(script),
                "{script:?}"
            );
            assert!(
                !probe_seeds(script).is_empty(),
                "missing probe seed for {script:?}"
            );
            for seed in probe_seeds(script) {
                assert_eq!(seed.script(), script, "{script:?} seed {seed:?}");
            }
            if let Some(virama) = probe_virama(script) {
                assert_eq!(virama.script(), script, "{script:?} virama");
            }
        }
        for script in [
            Script::Latin,
            Script::Han,
            Script::Hebrew,
            Script::Samaritan,
            Script::Mende_Kikakui,
            Script::Thaana,
            Script::Cypriot,
        ] {
            assert!(probe_seeds(script).is_empty(), "{script:?}");
            assert!(probe_virama(script).is_none(), "{script:?}");
        }
    }
}
