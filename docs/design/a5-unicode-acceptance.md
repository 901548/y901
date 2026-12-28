# A5: Unicode shaping acceptance matrix

> 状态：A5 验收矩阵已实现并通过验证；后续 P2.5/P2.6 又补充了 TTC/partial
> coverage fixtures 与私有 fallback resolver，但本记录仍以 A5 的 shaping
> 验收范围为准。`text/mapping.rs` 始终是 private module，由 shaped 布局内部
> 校验调用，**不是公开 API**；完整生产 fallback 的跨平台验收仍未完成。
>
> 代码入口：
> - `crates/y901-render/src/text/layout/acceptance.rs`
> - `crates/y901-widgets/src/text_input/acceptance.rs`
> - `crates/y901-render/testdata/fonts/`

## 1. 目标与边界

A5 用固定测试字体与 synthetic tests 的组合矩阵，验证 Unicode shaping 从
UTF-8 source range、glyph ownership、grapheme association 一直到 UI 几何、
命中测试与选区范围的一致性。测试不允许依赖宿主机安装字体，也不允许用被测
算法本身生成 expected。

本阶段覆盖：

- Latin、Arabic、Devanagari、CJK（SC/TC/JP/KR）、Emoji 与 Bidi 矩阵。
- 真实 rustybuzz shaping 输出的 glyph ID、advance、offset、宽度与 anchor
  对照。
- SoftBackend 的 metrics、caret、baseline、Typography geometry 与 shaped
  布局结果对照。
- TextInput 的 layout bytes、hit testing、visual stops、selection 与 split
  grapheme 行为。
- ZWNJ 等 shaper 输出的 grapheme 内部合法 UTF-8 anchor。

本阶段不覆盖：

- 生产 font fallback、自动重选或复杂脚本上下文安全切面。
- TTC/OTC 非零 face index 的生产 runtime 验证。
- macOS、原生 Wayland 平台服务（键盘布局/IME/剪贴板）、真实屏幕阅读器与性能验收。
- A2/A3 之外的公开 mapping API 或生产 layout 行为变更。

## 2. 固定字体 fixture

所有验收测试通过 `include_bytes!` 加载 `crates/y901-render/testdata/fonts/`
中的固定字体，不安装、不查询宿主机字体。`test_fonts.rs` 的 fixture 测试
校验 `SHA256SUMS` 覆盖全部 19 个字体 payload，并验证新增字体的 cmap 覆盖
预期字符。来源、版本、版权、生成方式与许可证记录在
`testdata/fonts/README.md`；Noto 子集使用 `LICENSE-OFL-1.1.txt`，DejaVu
系列使用 `LICENSE-DejaVu.txt`。

基础矩阵使用 8 个 fallback slot face 加 `DejaVuSansMono.ttf`（替换/缓存
测试）共 9 个基础 payload；P2.5/P2.6 又加入双 face 的 `DejaVu-test.ttc`、
四个 deterministic partial-coverage / sequence-negative 子集，随后补齐 CFF
OTC `Y901Cff-test.otc`、`NotoSansVar-test.ttf`、`Y901Locale-test.ttf` 与两个
cmap-only 复杂脚本负例，因此当前 `SHA256SUMS` 共 19 个字体 payload，
另有许可证、README 与校验清单。

| Fallback slot | Fixture | 用途 |
|---|---|---|
| 0 | `DejaVuSans.ttf` | Latin、combining mark、Arabic/Hebrew、kerning、不支持 emoji |
| 1 | `NotoSansSC-test.ttf` | 简体中文与 CJK 标点 |
| 2 | `NotoEmoji-test.ttf` | 基础 emoji、regional indicator、skin tone |
| 3 | `NotoSansDevanagari-test.ttf` | Devanagari reordering、conjunct、combining mark |
| 4 | `NotoSansJP-test.ttf` | 日文汉字与假名 |
| 5 | `NotoSansKR-test.ttf` | 韩文 Hangul |
| 6 | `NotoSansTC-test.ttf` | 繁体中文 |
| 7 | `NotoEmojiSequences-test.ttf` | ZWJ family 与 keycap 序列 |

Noto 子集与派生部分覆盖子集均固定为仓库内二进制，SHA-256 记录在
`SHA256SUMS`；CSS subset URL 只作为生成来源记录，实际可复现边界是已提交
的字体文件、README 中记录的命令与校验和。`DejaVu-test.ttc` 的 face 0/1
覆盖 `DejaVuSans.ttf` / `DejaVuSansMono.ttf`。A5 当时未提交 CFF 轮廓的 OTC
fixture；后续 P2.5 已追加 `Y901Cff-test.otc` 并验证 CFF OTC face 0/1 的显式
bytes、shaping 与 rasterization 路径，平台 locator 发现真实系统 CFF OTC 仍
未验收。

## 3. Renderer 验收矩阵

`crates/y901-render/src/text/layout/acceptance.rs` 中的 8 个测试全部验证最终
`ShapedLayoutBuild` 结果，而不是 helper 的内部返回值。共享 helper 先断言：

- 全局 grapheme partition 与独立计算的 UTF-8 边界一致。
- `source_completeness` 与 `ownership_accounting_completeness` 为 `Complete`；
  非空文本的 `valid_ownership_availability` 为 `Available`，空文本为
  `Unavailable`。
- fragment 连续覆盖整段文本，cluster envelope 连续覆盖 fragment，anchor 与
  range 端点都是合法 UTF-8 字符边界。
- 每个输入 glyph 恰有一个 cluster owner；每个 cluster 的 `grapheme_ids` 是
  与全局 grapheme 的半开重叠精确集合；每个 grapheme 都至少被一个 cluster
  关联。
- `association_completeness` 只在源码完整、ownership 完整且每个 grapheme
  都有 association 时为 `Complete`。
- laid glyph 数量与 mapping glyph ownership 一一对应，anchor 来自 mapping
  输出，x/y 有限。
- caret byte 表严格等于去重后的全局 grapheme 边界，`caret_x` 与
  `caret_offset` 往返一致。

对照真实 shaping 时，`assert_layout_matches_raw` 逐 glyph 比较 face、glyph
ID、anchor、x/y、advance 与总宽度；`assert_backend_matches_build` 比较
SoftBackend shaped line、cache hit 一致性、`measure_text`、`caret_x` /
`caret_offset`，以及启用 `with_typography_geometry()` 的
`ProportionalEngine` 行盒宽度、高度、baseline、方向、caret 与 glyph 几何。

### 3.1 Latin

测试：`latin_matrix_preserves_glyph_ids_advances_offsets_and_mapping`。

- ASCII `"Hello"`：glyph ID `[43, 72, 79, 79, 82]`，anchor `[0, 1, 2, 3, 4]`，
  宽度 `40.554688`，每个 glyph 的 advance 与 raw shaping 精确一致，6 个 caret
  停靠点覆盖 0..=5。
- Extended Latin `"é"`：glyph `171`，单个 grapheme range `0..2`，宽度
  `9.84375`。
- Combining mark `"x\u{0301}"`：glyph `[91, 690]` 共享 anchor `[0, 0]`，单个
  cluster 覆盖 `0..3` 且只关联 grapheme `[0]`，caret 为 `(0, 0.0)` 与
  `(3, 9.46875)`。
- Ligature `"fi"` / `"fl"`：分别输出 glyph `5042` / `5043`，一个 cluster
  覆盖 `0..2`，同时关联 grapheme `[0, 1]`，caret 保留两个 grapheme 起点。
- Kerning `"AV"`：glyph `[36, 57]`，anchor `[0, 1]`，第二 glyph x 为
  `9.921875`，总宽 `20.867188` 严格小于单独 `A` 与 `V` 宽度之和。

### 3.2 Arabic

测试：`arabic_matrix_handles_rtl_joining_zwnj_marks_and_mixed_direction`。

- RTL `"مرحبا"`：glyph ID `[5256, 5260, 5277, 5288, 5341]`，逻辑 anchor 降序
  `[8, 6, 4, 2, 0]`，宽度 `36.992188`，caret 按逻辑递增而从右向左定位。
- Joining `"بب"`：glyph `[5258, 5259]`，不包含孤立形式 glyph `1366`，宽度
  `20.164063`。
- Lam-alef `"لا"`：合并为单个 glyph `5365`，cluster range `0..4`，精确关联
  grapheme `[0, 1]`。
- ZWNJ `"ب\u{200C}ت"`：grapheme 为 `0..5` 与 `5..7`，glyph 为
  `[1368, 3, 1366]`，anchor 为逻辑降序 `[5, 2, 0]`；cluster 精确为
  `(anchor 0, 0..2, glyph [2], grapheme [0])`、
  `(anchor 2, 2..5, glyph [1], grapheme [0])`、
  `(anchor 5, 5..7, glyph [0], grapheme [1])`；无诊断，caret 为
  `(0, 30.125)`、`(5, 15.0625)`、`(7, 0.0)`。
- Combining mark `"م\u{0651}"`：glyph `[1402, 1390]` 共享 anchor `0`，mark 的
  y offset 为 `1.953125`，单个 cluster range `0..4` 只关联 grapheme `[0]`。
- Mixed direction `"abc مرحبا 123"`：三个 visual fragment 为
  `(0..4, Ltr)`、`(15..18, Ltr)`、`(4..15, Rtl)`，glyph 与 anchor 序列逐项
  匹配 raw shaping，宽度 `106.46094`。

### 3.3 Devanagari

测试：`devanagari_matrix_handles_reordering_conjuncts_and_combining_marks`。

- Reordering `"कि"`：cmap 直映射为 `क = 4`、`ि = 3`，shaped 输出必须为
  glyph `[12, 4]`，anchor `[0, 0]`，宽度 `16.432`，caret 只在 `0` 与 `6`。
- Conjunct `"क्ष"`：合并为单个 glyph `6`，grapheme range `0..9`，宽度
  `11.472`。
- Complex cluster `"किं"`：glyph `[19, 4, 26]`，advance `[4.144, 12.288, 0.0]`，
  单个 cluster 覆盖 `0..9`，glyph ownership `[0, 1, 2]`，只关联 grapheme
  `[0]`，宽度 `16.432`。

### 3.4 CJK

测试：`cjk_matrix_uses_script_faces_and_keeps_wrapping_lossless`。

- 简体中文 `"中文世界"`：全部落在 face 1，glyph `[5, 8, 4, 12]`，anchor
  `[0, 3, 6, 9]`，宽度 `64.0`。
- 繁体中文 `"繁體中文"`：逐字符选择 face 6/6/1/1 的精确 glyph
  `[(6, 4), (6, 5), (1, 5), (1, 8)]`，shaping item 为 `[0, 0, 1, 1]`，宽度
  `64.0`。
- 日文 `"日本語のカ"`：汉字与假名分别使用 face 1/1/1/4/4，glyph 精确为
  `[9, 10, 13, 2, 3]`，item 为 `[0, 0, 0, 1, 2]`，宽度 `80.0`。
- 韩文 `"한국어한글"`：face 5，glyph `[50, 25, 36, 50, 31]`，宽度 `73.6`。
- CJK 标点 `"中文、。"`：face 1，glyph `[5, 8, 2, 3]`，宽度 `64.0`。
- 换行 `"中文、。中文世界"`（max width `48`）：`ProportionalEngine` 至少产生
  两行，每行满足 UTF-8 边界连续覆盖、宽度不超过上限、行首/行尾不违反
  kinsoku 禁则、方向与 baseline 正确，末行累计 end 等于文本长度；同时
  `y901_ui::wrap::wrap` 拼接结果与原文完全一致，无丢字或重复。

### 3.5 Emoji

测试：`emoji_matrix_uses_sequences_fallback_and_reports_missing_evidence`。

- Variation selector `"❤️"`：glyph `[4076, 3]` 共享 anchor `0`，grapheme
  `0..6`，宽度 `13.40625`；`NotoEmoji-test.ttf` 没有 U+2764 + U+FE0F 的
  format-14 UVS 或 GSUB 替换证据，因此同时产生 1 条 `PartialSequence` 诊断
  （`source_range = 0..6`，codepoints `[0x2764, 0xFE0F]`，`notdef_count = 0`）。
- Regional indicators `"🇨🇳"`：face 2、glyph `15`，grapheme `0..8`，宽度
  `20.3125`。
- Skin tone `"👍🏽"`：face 2、glyph `8`，grapheme `0..8`，宽度 `20.3125`。
- ZWJ family `"👨‍👩‍👧‍👦"`：face 7、glyph `34`，单个 grapheme `0..25`，
  宽度 `20.3125`。
- Keycap `"1\u{FE0F}\u{20E3}"`：face 7、glyph `[46, 1]`，grapheme `0..7`，
  宽度 `20.3125`。
- 无序列 fixture 的 fallback：移除 slot 7 后，family 序列全部留在 primary
  face 0，并与 raw DejaVu shaping 一致；产生且只产生 1 条 `MissingCmap`
  诊断，`source_range` 为 `0..25`，codepoints 为完整逻辑序列，`fragment_id`
  为 `FragmentId(0)`，`direction` 为 `Ltr`，`primary_face == selected_face`
  为 face 0，`candidate_faces` 为空，`notdef_count` 等于实际 glyph 0 数量，
  `glyph_evidence_ids` 覆盖全部 7 个输入 glyph 且序号连续。该场景中 DejaVu
  会把 ZWJ 映射到非零 glyph 3，因此测试断言的是实际 missing evidence，而
  不是假设所有输出 glyph 都为 0。

### 3.6 Bidi

测试：`bidi_matrix_preserves_logical_ranges_visual_order_and_nested_directions`。

- LTR + RTL + numbers `"אבג 123"`：fragment 为 `(7..10, Ltr)` 与
  `(0..7, Rtl)`，glyph `[20, 21, 22, 3, 1321, 1320, 1319]`，anchor
  `[7, 8, 9, 6, 4, 2, 0]`，宽度 `62.164063`，caret 的逻辑字节顺序与视觉 x
  分离。
- 嵌套方向 `"abc مرحبا (123) def"`：5 个 fragment 的精确范围与方向为
  `(0..4, Ltr)`、`(19..20, Rtl)`、`(16..19, Ltr)`、`(4..16, Rtl)`、
  `(20..24, Ltr)`；完整 glyph 序列、anchor 序列、宽度 `149.66406` 与 20 个
  caret 停靠点逐项验证。

### 3.7 SoftBackend 几何与空文本

- 测试：`soft_backend_metrics_baselines_and_typography_geometry_match_shaping`。
  对 `"Hello"`、`"مرحبا"`、`"ب\u{200C}ت"`、`"कि"`、`"中文世界"`、`"❤️"`、
  `"👨‍👩‍👧‍👦"`、`"אבג 123"`、`"abc مرحبا (123) def"` 逐一比较 mapping
  构造结果与 SoftBackend、缓存命中、metrics、ProportionalEngine 几何。
- 测试：`empty_text_keeps_complete_empty_mapping_and_zero_width_caret`。
  空文本保持 source 与 ownership accounting 为 `Complete`，valid ownership
  与 association 为 `Unavailable`，grapheme/fragment/glyph 全为空，只有一个
  byte `0`、x `0.0` 的 caret。

## 4. ZWNJ 与 grapheme 内部合法 anchor

rustybuzz 在 `MonotoneGraphemes` cluster level 下可能为 ZWNJ 等 default
ignorable 输出 grapheme 内部的合法 UTF-8 字符边界。例如
`"ب\u{200C}ت"` 的 global grapheme 是 `0..5` 与 `5..7`，而 shaper 会输出
anchor `2`（位于 `0..5` 内部、仍是 UTF-8 字符边界）。

`text/layout.rs` 的 `collect_item_diagnostics` 原先要求 anchor 必须是
grapheme 边界，会错误拒绝这种真实 shaping 输出。修复后：

- anchor 仍必须位于所属 shaping item 范围内，且是合法 UTF-8 字符边界；
  越界或落在多字节字符内部仍 fail closed。
- cluster envelope 按 `[start, next_offset)` 建立，并用半开重叠计算关联的
  grapheme 集合；不假设 anchor 必须是 grapheme 起点，也不重新切分文本。
- `"ب\u{200C}ت"` 因而得到完整 mapping，无诊断，caret 仍只出现在全局
  grapheme 边界 `0`、`5`、`7`，不会在 grapheme 内部制造停靠点。

## 5. Widget / TextInput 验收

`crates/y901-widgets/src/text_input/acceptance.rs` 中的 3 个测试验证完整
交互链路：

- `input_layout_matches_shaped_backend_and_hit_testing`：覆盖 11 个
  Latin/Arabic/ZWNJ/Devanagari/CJK/Emoji/Bidi/split-grapheme 文本。
  `TextInput` 的方向与 runs 等于 `BidiParagraph`，layout 宽度等于后端，layout
  byte 列表严格等于全局 grapheme 边界，`x_of_byte` 使用同一 shaped caret
  表；visual stops 与独立计算逐项一致；`byte_at_x` 在停靠点、±0.25 邻域与
  中点采样时只返回真实全局 grapheme 边界。
- `selection_spans_preserve_graphemes_and_disjoint_bidi_runs`：覆盖 Latin、
  ligature、Arabic、ZWNJ、Devanagari 多字节 grapheme 内部选区、CJK、Emoji、
  Hebrew + digit 与嵌套 Bidi 的 selection span 精确 x 区间。
- `split_grapheme_keeps_visual_runs_without_inner_hit_stop`：对
  `"\u{0600}\u{0627}"` 验证单个 global grapheme 被 Bidi 切成
  `[2..4 Rtl, 0..2 Ltr]` 两个 visual run 后，layout 仍只暴露 byte `0` 与 `4`，
  不产生 byte `2` 的内部停靠点；visual stops 为 `(4, 0.0, run 0)` 与
  `(0, 4.4453125, run 1)`，任意 `byte_at_x` 采样都不会返回 `2`，整体选区
  `0..4` 保持连续。

## 6. 验证记录（A5 阶段历史快照）

下表记录 A5 阶段当时的验证结果，不是 0.15.0 候选版本的最终全量结果；
后续新增测试/修复后，以 `RELEASE_NOTES_v0.15.0.md` 与 CI 输出为准。所有命令
使用 `--locked`、`CARGO_INCREMENTAL=0` 与独立 target 目录（示例中记为
`<独立 target 目录>`）：

| 检查 | 结果 |
|---|---|
| `cargo test -p y901-render --lib --features shaping` | 367 passed, 1 ignored |
| `cargo test -p y901-ui --lib` | 358 passed |
| `cargo test -p y901-widgets --lib` | 576 passed, 1 ignored |
| `cargo test -p y901-widgets --lib --features shaping` | 579 passed, 1 ignored |
| `cargo test -p y901-backend-win32 --lib --features shaping` | 243 passed, 2 ignored |
| `cargo test -p y901 --lib --features shaping` | 61 passed |
| `cargo test --workspace --lib` | 1982 passed, 4 ignored |
| `cargo check --workspace --all-targets` | exit 0 |
| `cargo clippy --workspace --all-targets -- -D warnings` | exit 0 |
| `cargo check -p y901-backend-x11 --lib --target x86_64-unknown-linux-gnu --features shaping` | exit 0 |
| `cargo check -p y901-shell --lib --target wasm32-unknown-unknown --features shaping` | exit 0 |
| `cargo check -p y901 --lib --target wasm32-unknown-unknown --features shaping` | exit 0 |
| `cargo fmt --all -- --check` | exit 0 |
| `git diff --check` | exit 0 |
| `scripts/check-architecture.ps1` | exit 0（12 crates, 41 edges） |
| `scripts/check-doc-links.ps1` | exit 0 |

## 7. 后续边界

A5 完成不代表生产字体系统完成。当前后续阶段已经实现 `FontCatalog`、
私有 fallback resolver、TTC face 1 与 CFF OTC face 0/1 验证、私有平台
locator，并把 Win32 DirectWrite 与 Linux fontdb locator 接入各自自研引擎生产
构造路径；但平台 locator 发现真实系统 CFF OTC、完整 deterministic fallback、
跨平台复杂脚本上下文安全切面、多 face metrics 的生产验收以及真实设备上的
shaped/fallback 路径仍属于后续工作。
`text/mapping.rs` 的 private 边界没有改变，也没有把它暴露为公共 API 或宣称
完整生产 fallback 已交付。
