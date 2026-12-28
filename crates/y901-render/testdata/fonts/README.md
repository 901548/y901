# Deterministic font test fixtures

These fonts are used only by unit tests in the Y901 workspace. They are not
runtime dependencies, not default fonts, and are not installed by any crate.

The checksums in `SHA256SUMS` are the reproducibility boundary for the font
payloads. Tests must load these files explicitly; they must not fall back to
fonts installed on the host machine.

## DejaVuSans.ttf and DejaVuSansMono.ttf

- Family/version: DejaVu Sans 2.37, DejaVu Sans Mono 2.37
- Source archive:
  `https://github.com/dejavu-fonts/dejavu-fonts/releases/download/version_2_37/dejavu-fonts-ttf-2.37.zip`
- Source archive SHA-256:
  `7576310B219E04159D35FF61DD4A4EC4CDBA4F35C00E002A136F00E96A908B0A`
- Files inside the source archive:
  `ttf/DejaVuSans.ttf`, `ttf/DejaVuSansMono.ttf`
- License: Bitstream Vera / DejaVu license, see `LICENSE-DejaVu.txt`
- Retrieval date: 2026-12-15
- Test scenarios:
  - Latin proportional glyphs and metrics
  - Arabic and Hebrew shaping
  - combining marks and grapheme clusters
  - font replacement and cache invalidation (Sans vs. Mono)

The DejaVu Sans cmap was checked for U+0041, U+0301, U+0645, U+0631, U+05D0,
and U+05E9. It has no CJK glyphs and intentionally lacks U+1F44D, the regional
indicators, and the emoji skin-tone modifiers used by the fallback tests.
DejaVu does contain U+1F600 and U+2764; tests therefore use U+1F44D when they
need a character that is unambiguously provided by the emoji fixture.

## DejaVu-test.ttc

- Container: TrueType Collection (`ttcf`), two faces.
- Face 0: DejaVu Sans 2.37 (`DejaVuSans.ttf`), family `DejaVu Sans`.
- Face 1: DejaVu Sans Mono 2.37 (`DejaVuSansMono.ttf`), family
  `DejaVu Sans Mono`.
- Generation: built deterministically on 2026-12-17 from the two committed TTF
  payloads with fontTools 4.57.0 (`TTCollection`), without modifying any
  outline, cmap, metric or name table of either face.
- License: Bitstream Vera / DejaVu license, see `LICENSE-DejaVu.txt`.
- Intended test scenarios:
  - TTC face 0 and non-zero face parsing and metrics;
  - shared `FontResourceSnapshot` with distinct `ResolvedFaceId`s;
  - invalid face index and truncated/corrupt collection rejection;
  - shaping and rasterization both consuming the same collection face index.

The collection shares the `ttcf` container layout with OpenType Collections
(OTC). Face-index plumbing is also exercised by the CFF-based
`Y901Cff-test.otc` fixture below.

## Y901Cff-test.otc

- Container: OpenType Collection (`ttcf`), two faces, both with `CFF `
  outlines and no `glyf` table.
- Generation: built deterministically on 2026-12-22 by Y901 contributors with
  fontTools 4.57.0 (`FontBuilder`, `T2CharStringPen`, `TTCollection`). No
  third-party font data is included; the generated font payload is covered by
  the repository's MIT/Apache-2.0 license.
- Face 0: family `Y901 CFF Test A`, `A` advance 600, `B` advance 500, with a
  triangle `A` and rectangle `B`.
- Face 1: family `Y901 CFF Test B`, `A` advance 900, `B` advance 700, with a
  wider rectangle `A` and triangle `B`.
- Intended test scenarios:
  - CFF-based OTC face 0 and face 1 parsing;
  - invalid face index rejection;
  - distinct advances/outlines proving shaping and rasterization consume the
    selected collection face rather than a shared TrueType path;
  - glyph cache identity carrying the resolved collection face.

The committed binary and its SHA-256 are the reproducibility boundary; tests
load it explicitly and never depend on a system-installed CFF font.

## NotoSansSC-test.ttf

- Family/version: Noto Sans SC, `Version 2.004-H2`
- Copyright: `(c) 2014-2021 Adobe (http://www.adobe.com/), with Reserved Font
  Name 'Source'.`
- Source: Google Fonts CSS API text subset request:
  `https://fonts.googleapis.com/css2?family=Noto+Sans+SC&text=中文日本語你好世界父、。`
- Generation: the CSS response was requested on 2026-12-15 and the returned
  TrueType `src` URL was downloaded once. Google generates this subset URL
  server-side; the URL is not a durable release URL. The committed binary and
  its SHA-256 are therefore the authoritative fixture.
- License: SIL Open Font License 1.1, see `LICENSE-OFL-1.1.txt`
- Coverage checked in the cmap:
  U+4E2D 中, U+6587 文, U+65E5 日, U+672C 本, U+8A9E 語, U+4F60 你,
  U+597D 好, U+4E16 世, U+754C 界, U+7236 父, U+3001 、, U+3002 。
- Intended test scenarios:
  - deterministic CJK fallback
  - missing-glyph reporting before fallback and its removal afterwards
  - CJK/emoji cluster face selection

This is intentionally a tiny text subset, not a general-purpose CJK font.

## NotoEmoji-test.ttf

- Family/version: Noto Emoji, `Version 3.006`
- Copyright: `Copyright 2013-2026 Google LLC`
- Source: Google Fonts CSS API text subset request:
  `https://fonts.googleapis.com/css2?family=Noto+Emoji&text=😀👍❤️🇨🇳🏽`
- Generation: the CSS response was requested on 2026-12-15 and the returned
  TrueType `src` URL was downloaded once. As with the CJK subset, the committed
  binary and SHA-256 are authoritative.
- License: SIL Open Font License 1.1, see `LICENSE-OFL-1.1.txt`
- Coverage checked in the cmap:
  U+1F600 😀, U+1F44D 👍, U+2764 ❤, U+FE0F, U+1F1E8, U+1F1F3, U+1F3FD
- Variation-selector evidence: cmap format-14 contains only default UVS
  entries for U+FE0E with U+2764 and U+1F44D. There is no U+2764 + U+FE0F
  non-default UVS mapping and no GSUB substitution for that pair, even though
  U+FE0F itself has a standalone cmap entry.
- Intended test scenarios:
  - deterministic emoji fallback and missing-glyph behavior
  - fail-closed variation selector handling: `❤ + U+FE0F` reports
    `SequenceUnsupported` (`MissingGlyphReason::PartialSequence`), while
    `❤ + U+FE0E` uses the format-14 default UVS and is explicitly covered
  - regional-indicator and skin-tone cluster selection

The subset contains monochrome TrueType outlines. It verifies cmap, fallback,
cluster and caret boundaries, not color-emoji rasterization.

## NotoEmojiSequences-test.ttf

- Family/version: Noto Emoji, `Version 3.006`
- Copyright: `Copyright 2013-2026 Google LLC`
- Source: Google Fonts CSS API text subset request:
  `https://fonts.googleapis.com/css2?family=Noto+Emoji&text=👨‍👩‍👧‍👦1️⃣`
- Generation: requested on 2026-12-17. As with the other Noto subsets, the
  committed binary and its SHA-256 are authoritative because the CSS subset URL
  is not a durable release URL.
- Coverage checked in the cmap:
  U+1F468 👨, U+1F469 👩, U+1F467 👧, U+1F466 👦, U+200D ZWJ, U+0031 1,
  U+FE0F, U+20E3.
- License: SIL Open Font License 1.1, see `LICENSE-OFL-1.1.txt`
- Intended test scenarios:
  - ZWJ family sequence mapping and grapheme association
  - keycap sequence coverage and variation-selector handling

This subset contains monochrome TrueType outlines and is intentionally limited
to the sequences above.

## NotoSansDevanagari-test.ttf

- Family/version: Noto Sans Devanagari, `Version 2.007`
- Copyright: `Copyright 2022 The Noto Project Authors
  (https://github.com/notofonts/devanagari)`
- Source: Google Fonts CSS API text subset request:
  `https://fonts.googleapis.com/css2?family=Noto+Sans+Devanagari&text=किंक्षिा`
- Generation: requested on 2026-12-17. The committed binary and its SHA-256 are
  the authoritative fixture.
- License: SIL Open Font License 1.1, see `LICENSE-OFL-1.1.txt`
- Coverage checked in the cmap:
  U+0915 क, U+0937 ष, U+093E ा, U+093F ि, U+094D ्, U+0902 ं.
- Intended test scenarios:
  - Devanagari conjunct formation (`क्ष`)
  - vowel-sign reordering (`कि`)
  - combining nasal mark and complex cluster mapping

This is a tiny script subset with GSUB features `abvs`, `akhn`, `half` and
`pres`; it is not a general-purpose Devanagari font.

## Partial-coverage and sequence-negative fixtures

These four small subsets are derived deterministically from the committed
fixtures above with fontTools 4.57.0 (`python -m fontTools.subset`) on
2026-12-18. They carry the same license as their source fixture
(`LICENSE-DejaVu.txt` or `LICENSE-OFL-1.1.txt`) and exist only to exercise
fallback context decisions:

- `DejaVuSansArabicMeem-test.ttf`: DejaVu Sans subset with cmap coverage for
  U+0645 (م) only.
  - Command:
    `python -m fontTools.subset DejaVuSans.ttf --unicodes=U+0645 --layout-features=* --no-hinting --output-file=DejaVuSansArabicMeem-test.ttf`
  - Purpose: partial Arabic primary face for joining-context fallback.
- `DejaVuSansArabicRa-test.ttf`: DejaVu Sans subset with cmap coverage for
  U+0631 (ر) only.
  - Command:
    `python -m fontTools.subset DejaVuSans.ttf --unicodes=U+0631 --layout-features=* --no-hinting --output-file=DejaVuSansArabicRa-test.ttf`
  - Purpose: complementary Arabic face for `ContextUnsafe` tests.
- `NotoSansDevanagariKa-test.ttf`: Noto Sans Devanagari subset with cmap
  coverage for U+0915 (क) only.
  - Command:
    `python -m fontTools.subset NotoSansDevanagari-test.ttf --unicodes=U+0915 --layout-features=* --no-hinting --output-file=NotoSansDevanagariKa-test.ttf`
  - Purpose: partial Devanagari primary face for conservative Indic context.
- `NotoEmojiFamilyNoZwj-test.ttf`: Noto Emoji subset containing the four
  family emoji scalars U+1F468, U+1F469, U+1F467 and U+1F466 but
  intentionally omitting U+200D ZWJ.
  - Command:
    `python -m fontTools.subset NotoEmojiSequences-test.ttf --unicodes=U+1F468,U+1F469,U+1F467,U+1F466 --layout-features= --no-hinting --output-file=NotoEmojiFamilyNoZwj-test.ttf`
  - Purpose: cmap-covered but sequence-unsupported emoji family, separating
    sequence support from cmap coverage.

The `--no-hinting` flag is used for these derived diagnostics fixtures only;
the source fixtures keep their original tables unchanged.

## Cmap-only complex-script negatives

These two fixtures are derived deterministically from the committed Arabic and
Devanagari subsets above with fontTools 4.57.0 on 2026-12-26. Every table other
than `GSUB` and `GPOS` is retained, and neither font contains layout or
positioning tables:

- `DejaVuSansArabicMeemCmapOnly-test.ttf`: derived from
  `DejaVuSansArabicMeem-test.ttf` by deleting `GSUB` and `GPOS`.
  - Purpose: prove that U+0645 cmap coverage alone cannot satisfy a
    joining-script sequence-support probe; fallback must reject the face and
    select a face with real Arabic layout tables.
- `NotoSansDevanagariKaCmapOnly-test.ttf`: derived from
  `NotoSansDevanagariKa-test.ttf` by deleting `GSUB` and `GPOS`.
  - Purpose: prove that U+0915 cmap coverage alone cannot satisfy a complex
    script shaping probe; fallback must select a face with Devanagari layout
    tables even for a single scalar.

Generation used `TTFont(..., recalcTimestamp=False, recalcBBoxes=False)`,
removed only `GSUB` and `GPOS`, and saved with `font.save(...)`. The fixtures
carry the same license as their source (`LICENSE-DejaVu.txt` for the Arabic
negative and `LICENSE-OFL-1.1.txt` for the Devanagari negative) and exist only
to reject cmap-only complex-script faces.

## NotoSansJP-test.ttf, NotoSansKR-test.ttf and NotoSansTC-test.ttf

- Families/versions:
  - Noto Sans JP, `Version 2.004-H2;hotconv 1.0.118;makeotfexe 2.5.65603`
  - Noto Sans KR, `Version 2.004-H2;hotconv 1.0.118;makeotfexe 2.5.65603`
  - Noto Sans TC, `Version 2.004-H2;hotconv 1.0.118;makeotfexe 2.5.65603`
- Copyright: `(c) 2014-2021 Adobe (http://www.adobe.com/), with Reserved Font
  Name 'Source'.`
- Source: Google Fonts CSS API text subset requests made on 2026-12-17:
  - `https://fonts.googleapis.com/css2?family=Noto+Sans+JP&text=日本語のカ`
  - `https://fonts.googleapis.com/css2?family=Noto+Sans+KR&text=한국어한글`
  - `https://fonts.googleapis.com/css2?family=Noto+Sans+TC&text=繁體中文`
- License: SIL Open Font License 1.1, see `LICENSE-OFL-1.1.txt`
- Coverage checked in the cmap:
  - JP: 日 U+65E5, 本 U+672C, 語 U+8A9E, の U+306E, カ U+30AB
  - KR: 한국어한글 (U+D55C, U+AD6D, U+C5B4, U+D55C, U+AE00)
  - TC: 繁 U+7E41, 體 U+9AD4, 中 U+4E2D, 文 U+6587
- Intended test scenarios:
  - deterministic CJK script/face selection
  - Japanese kana, Korean Hangul, Traditional Chinese and CJK punctuation
  - line breaking and source-to-glyph mapping checks

CJK subsets include only the requested text and a space glyph; they are not
general-purpose CJK fonts.

## NotoSansVar-test.ttf

- Family/version: Noto Sans `Version 2.015` (`2.015;GOOG;NotoSans-Regular`),
  variable font with `fvar` axes:
  - `wght` 100..900, default 400
  - `wdth` 62.5..100, default 100
- Copyright: `Copyright 2022 The Noto Project Authors
  (https://github.com/notofonts/latin-greek-cyrillic)`
- Source: `https://raw.githubusercontent.com/google/fonts/main/ofl/notosans/NotoSans%5Bwdth%2Cwght%5D.ttf`
  - Source file SHA-256:
    `BFB7BB691513F12E734DC346C03A03F784912432D7E3FA8E56EFCF906FE86B3D`
    (2,049,096 bytes, retrieved 2026-12-23)
- Generation: subset deterministically with fontTools 4.57.0 on 2026-12-23:
  `python -m fontTools.subset "NotoSans[wdth,wght].ttf" --unicodes=U+0041,U+0042,U+0048,U+0049,U+0061,U+0062,U+0068,U+0069,U+0078 --no-hinting --output-file=NotoSansVar-test.ttf`
  - Committed subset: 6,824 bytes.
  - Preserved variation tables: `fvar`, `gvar`, `HVAR`, `MVAR`, `avar`,
    `STAT`, plus `cmap`/`hmtx`/`glyf`/`name`/`GSUB`/`GPOS`.
  - `--no-hinting` only drops TrueType instructions/`prep`; gvar/HVAR/MVAR
    remain intact, so axis instancing is still real.
- License: SIL Open Font License 1.1, see `LICENSE-OFL-1.1.txt`
- Coverage checked in the cmap: `A` U+0041, `B` U+0042, `H` U+0048,
  `I` U+0049, `a` U+0061, `b` U+0062, `h` U+0068, `i` U+0069, `x` U+0078.
- Intended test scenarios:
  - non-empty `VariationKey` acceptance when the `fvar` axis exists;
  - fail-closed rejection of unknown axes and out-of-range values;
  - `wght` 400 vs 700 producing different `hmtx`/HVAR advances and `gvar`
    outlines;
  - shaping and rasterization consuming the same variation instance;
  - glyph/shaping cache identity distinguishing variation instances.

This fixture is intentionally a nine-glyph subset, not a general-purpose
Latin font.

## Y901Locale-test.ttf

- Family/version: `Y901 Locale Test`, deterministic project-generated fixture.
- Generation: built on 2026-12-24 with fontTools 4.57.0 (`FontBuilder`,
  `TTGlyphPen`, `addOpenTypeFeaturesFromString`).
- Coverage checked in the cmap: `a` U+0061, `b` U+0062, `x` U+0078.
- GSUB: `latn` script with a `TRK ` language system and a `locl` single
  substitution `a -> b`. The default language system intentionally has no
  substitution.
- License: the generated payload is covered by the repository's MIT/Apache-2.0
  license; it contains no third-party font data or outlines.
- Intended test scenarios:
  - language-neutral shaping keeps `a` on its own glyph;
  - `tr` language input changes the shaped glyph id through `locl`;
  - language is carried through `FontSelectionRequest`, `ShapingFace`, engine
    cache identity and the fallback plan identity;
  - no test depends on a host-installed Turkish font.

The committed binary and its SHA-256 are the reproducibility boundary. This
fixture is deliberately tiny and is not a general-purpose locale font.

## Licensing

- `LICENSE-DejaVu.txt` is copied verbatim from the DejaVu 2.37 release.
- `LICENSE-OFL-1.1.txt` is the official SIL Open Font License 1.1 plaintext
  downloaded from `https://openfontlicense.org/documents/OFL.txt` on
  2026-12-15.
- The copyright notices for the Noto fixtures are recorded above and are also
  retained in each font's OpenType `name` table.
