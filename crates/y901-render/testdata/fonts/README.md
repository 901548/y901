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
- Intended test scenarios:
  - deterministic emoji fallback and missing-glyph behavior
  - variation selector, regional-indicator and skin-tone cluster selection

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

## Licensing

- `LICENSE-DejaVu.txt` is copied verbatim from the DejaVu 2.37 release.
- `LICENSE-OFL-1.1.txt` is the official SIL Open Font License 1.1 plaintext
  downloaded from `https://openfontlicense.org/documents/OFL.txt` on
  2026-12-15.
- The copyright notices for the Noto fixtures are recorded above and are also
  retained in each font's OpenType `name` table.
