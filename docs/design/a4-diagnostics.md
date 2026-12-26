# A4: Structured missing-glyph diagnostics

> 状态：A4 私有诊断闭环已实现并通过验证。诊断类型只通过 `#[doc(hidden)]` 的
> renderer/backend 桥接暴露，不属于稳定公共 API，也不从 facade re-export。
>
> 代码入口：`crates/y901-render/src/text/diagnostics.rs`。

## 1. 目标与边界

A4 把 T2-B1 的 cluster coverage 诊断和 A2/A3 的 multi-fragment mapping
证据统一成一份有界、可去重、可追踪的私有诊断记录。它只描述本次 shaped
布局实际观察到的事实，不负责生产 fallback、不自动重选字体，也不改变
已冻结的 shaping、字形缓存或 mapping fail-closed 契约。

本阶段覆盖：

- 结构化缺字诊断字段：源码范围、码点、脚本、方向、fragment identity、
  glyph evidence identity、精确字体面身份、候选面、选中面、原因、glyph 0
  数量。
- 独立的 ownership / association completeness 报告。
- 有界、确定性去重与 `diagnostics_dropped` 计数。
- 缺字原因与结构失败原因分离。
- 诊断只附加证据，不改变正常布局结果；结构错误仍 fail closed。

本阶段不覆盖：

- 生产 font fallback 或自动选面。
- 跨 frame / FontGeneration 的全局诊断生命周期和公开查询 API。
- 诊断面板、日志持久化、遥测上传。
- 复杂脚本上下文安全切分或 A5 Unicode 验收矩阵。

## 2. 数据模型

### 2.1 身份与源码范围

- `FragmentId`：一次 shaped 布局内按输入 fragment 顺序分配的私有身份，与
  mapping 内部 `FragmentId` 使用同一类型，避免诊断身份与 mapping 身份漂移。
- `GlyphEvidenceId { fragment, glyph_index }`：与 mapping 的 glyph ownership
  ledger 同源；`glyph_index` 是 fragment 内按输入 glyph 顺序连续编号。
- `SourceRange`：已规范化的半开 UTF-8 字节区间 `[start, end)`。
- `MissingGlyphDiagnostic` 的 `source_range` 始终是该诊断实际覆盖的逻辑源码
  范围；覆盖一个 shaping cluster 时可能跨多个 grapheme。

### 2.2 方向、脚本与字体身份

- `direction`：已知 shaping item 方向时为 `Ltr` / `Rtl`；fragment 级别、尚未
  确定 item 方向的结构失败为 `None`。
- `script`：shaping item 推导出的脚本证据；无法确定时为 `None`。
- `primary_face` / `candidate_faces` / `selected_face`：全部使用精确
  `ResolvedFaceId`，不得用 fallback slot 替代。`selected_face` 是实际用于
  shaping 或 `.notdef` 渲染的面。

### 2.3 原因分类

`MissingGlyphReason` 必须区分：

| 原因 | 含义 |
|---|---|
| `MissingCmap` | 至少一个必需标量在所有候选 face 中都没有非零 cmap 覆盖 |
| `NoSingleFaceCoversCluster` | 每个标量都有某个 face 覆盖，但没有单个 face 覆盖整个 cluster |
| `PartialSequence` | 单标量覆盖完整，但序列级 shaping 行为未被证明支持 |
| `ComplexScriptContextUnsafe` | 当前证据无法保证切换 face 后仍保持复杂文字上下文 |
| `InvalidFace` | 请求的 face 无法解析，或 shaping face 与选中的 `ResolvedFaceId` 不一致 |
| `CorruptFont` | shaper 无法从字体字节/collection face 构造可用 face |
| `GlyphZeroAfterShaping` | shaping 输出包含 glyph 0（`.notdef`） |
| `NoGlyphOutput` | 非空源码被覆盖，却没有任何 glyph 输出 |
| `InvalidClusterAnchor` | shaper glyph 的 cluster anchor 越界、落在非 UTF-8 边界或属于错误 item |
| `MappingStructuralFailure` | fragment/item 分区、ownership、grapheme association 或 mapping 全局契约失败 |

`MissingCmap` 与 `NoSingleFaceCoversCluster` 保留为独立原因，因为前者表示
“所有候选都不覆盖标量”，后者表示“标量各自可覆盖但无法由同一面承担整个
cluster”。二者不能合并为笼统的“缺字”。

## 3. 完整性与聚合

`ShapedLayoutReport` 和 `ShapedRunsReport` 携带：

- `ownership_completeness`：`Complete` / `Partial` / `Unavailable`。
- `association_completeness`：`Complete` / `Partial` / `Unavailable`。

`Complete` 只说明 mapping 的证据账本完整，不代表复杂脚本语义或 fallback
已被证明正确。legacy face 路径没有 resolution 诊断证据时报告 `Unavailable`，
不得伪造 `Complete`。

## 4. 去重与有界内存

- 单次布局最多保存 `MAX_MISSING_GLYPH_DIAGNOSTICS = 64` 条诊断。
- 去重身份由源码范围、码点、脚本、方向、fragment、原因、primary face 和
  selected face 共同决定；不依赖易碰撞的短 hash。
- 同一身份再次出现时合并 `notdef_count`、并集 `glyph_evidence_ids` 与
  `candidate_faces`，保持确定性顺序。
- 单条诊断的估算 payload（结构本身、codepoints、glyph evidence、字体身份与
  变体轴）上限为 16 KiB；超预算的新诊断直接计为 dropped，超预算的合并保持
  原诊断不变并计为 dropped。
- 达到 64 条上限后不再保存新身份，只增加 `diagnostics_dropped`；已保存且
  未超过 payload 预算的身份仍会去重聚合。
- `diagnostics_dropped` 明确统计**未被保留的诊断事件数**，不是跨布局去重后的
  全局唯一身份数；因为达到上限后不额外分配无界去重表，同一未保留事件再次
  出现仍会按事件计数。
- 正常布局不会因诊断生成、去重或截断而失败；只有真实结构契约破坏才 fail
  closed。

## 5. 生产路径

- `collect_item_diagnostics` 为每个 cluster span 填充 fragment / glyph
  evidence identity，并在有 glyph 输出时记录对应 evidence 集合。
- `NoGlyphOutput` 只在非空 grapheme 没有 glyph 覆盖且 coverage 已完整时报告；
  若 coverage 本身缺失，仍以 coverage 原因为准。
- `InvalidFace`、`CorruptFont` 在 shaping face 解析或 rustybuzz 构造失败时由
  内部失败路径记录；public `Option` 入口继续保持 fail closed。
- `InvalidClusterAnchor` 和 `MappingStructuralFailure` 由 mapping 的结构化
  失败信息转换；无效 anchor 保留 fragment / glyph evidence 身份，结构失败
  保留安全的源码范围。
- Soft、GPU 和 Win32 shaped cache 保存诊断、截断计数与 completeness，
  cache hit 返回同一份诊断证据。

## 6. 验证记录

以下验证均在当前源码状态、独立 `CARGO_TARGET_DIR` 和 `--locked` 下执行：

- `y901-render` shaping 库测试：358 passed，0 failed，1 ignored。
- `y901-ui` 库测试：358 passed，0 failed。
- `y901-widgets` 库测试：576 passed，0 failed，1 ignored。
- `y901-backend-win32` shaping 库测试：243 passed，0 failed，2 ignored。
- `y901` facade shaping 库测试：61 passed，0 failed。
- 全 workspace 库测试：1982 passed，0 failed，4 ignored。
- `cargo check --workspace --all-targets`：通过。
- `cargo clippy --workspace --all-targets -- -D warnings`：通过。
- Linux/X11 shaping compile-only、WASM shell/facade shaping compile-only：通过。
- `cargo fmt --all -- --check`、`git diff --check`：通过。
