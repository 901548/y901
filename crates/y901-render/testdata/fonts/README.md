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

## Licensing

- `LICENSE-DejaVu.txt` is copied verbatim from the DejaVu 2.37 release.
- `LICENSE-OFL-1.1.txt` is the official SIL Open Font License 1.1 plaintext
  downloaded from `https://openfontlicense.org/documents/OFL.txt` on
  2026-12-15.
- The copyright notices for the two Noto fixtures are recorded above and are
  also retained in each font's OpenType `name` table.
