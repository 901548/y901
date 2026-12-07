# Web smoke test font

`web-smoke-latin.ttf` is a deterministic font fixture for the browser smoke
suite. CI checks out a clean tree without `www/fonts/default.ttf` (runtime
fonts are intentionally gitignored), but the WebGL atlas recovery probes need
real glyph outlines to upload a glyph atlas.

When `www/fonts/default.ttf` is missing, `scripts/web-smoke.ps1` copies this
fixture there. An existing developer or production font is never overwritten.

Source:

- Upstream: `NotoSans-Regular.ttf`
- Repository: <https://github.com/notofonts/noto-fonts>
- URL: <https://github.com/notofonts/noto-fonts/blob/main/hinted/ttf/NotoSans/NotoSans-Regular.ttf>
- Upstream SHA-256: `B85C38ECEA8A7CFB39C24E395A4007474FA5A4FC864F6EE33309EB4948D232D5`

The committed subset contains printable ASCII (`U+0020..U+007E`) and was
produced with FontTools:

```powershell
python -m fontTools.subset NotoSans-Regular.ttf `
  --unicodes=U+0020-007E --layout-features='*' `
  --name-IDs='*' --name-legacy --name-languages='*' `
  --glyph-names --symbol-cmap --legacy-cmap `
  --notdef-glyph --notdef-outline --recommended-glyphs `
  --output-file=www/test-fonts/web-smoke-latin.ttf
```

Subset SHA-256: `4BBAC150626876D5CF7E564ADA9A3D4EE6083BC0427F4E8EE831D693A5063EEE`

License: SIL Open Font License 1.1. See `OFL.txt`.
