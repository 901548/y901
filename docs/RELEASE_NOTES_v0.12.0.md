# Y901 v0.12.0 发布说明

> **状态：已于 2026-12-07 发布。** 12/12 crate 已上传 crates.io，均为
> `0.12.0` 且未 yank；annotated tag `v0.12.0` 已推送；独立 consumer 从
> registry 编译通过，docs.rs 12/12 页面可访问。代码候选为 `be8634e`，tag
> 指向证据提交 `923b917`。

0.12 的主线不是扩大“终端/GUI 二选一”的话题，而是把通用 GUI 框架从
“能画、能显示”推进到“复杂文本可用、原生浮层完整、开发者可诊断、性能有门禁”。
框架仍然是纯 Rust、零 C/C++ 构建依赖，默认 `y901` 门面不包含终端、PTY 或进程
启动依赖。

## 重点：Text 2.0

- `TextInput` / `TextArea` 的光标、选区与命中改为 grapheme cluster 边界；
  shaped 路径使用同一份逻辑字节到视觉 X 的光标表，默认 cell 路径保持原行为。
- `TextLabel` / `RichText` / `TextArea` 的测量、软换行与绘制消费同一份 shaped
  布局；补齐 UAX #14 简版折行、CJK 避头尾 v1、bidi 行内顺序和逐 run 字体面回退。
- emoji ZWJ、肤色修饰符、区域指示符、keycap、emoji tag 与家庭序列不再被
  Backspace/Delete/caret 从簇内拆开。
- 缺字不再静默吞掉：`GlyphCoverage` / `coverage_report` / `missing_chars`
  和 SoftBackend 的缺字日志可用于定位字体覆盖问题。
- `shaping` 仍是可选 feature；Windows D3D11 默认自研字体引擎，显式
  `Y901_FONT=legacy` 才回退 DirectWrite。Windows、Linux/X11 与真实 Chrome
  都有 shaped 控件证据。

## 重点：Native Popup 2.0

- Win32 与 X11 都支持有序原生弹层栈、独立表面、键盘/指针所有权和失败整栈回退。
- 每个弹层拥有独立无障碍根；Win32 使用 UIA provider，X11 使用独立 AT-SPI root。
- X11 为每层创建独立 IBus InputContext，并在关闭时显式 `Destroy`；真实
  IBus 1.5.26 + Xvfb 回归通过。
- 指针捕获按主树/浮层 owner 分开；关闭弹层会清理 capture 并通知
  `pointer_capture_lost()`，避免控件残留拖拽态。
- Web 继续使用窗口内 Overlay，不伪装成独立 OS 窗口。

## 重点：Developer Kit

- `y901-app` 独立模板可在 Windows、Linux/X11 与 WASM 三端构建；模板有自己的
  `Cargo.lock` 与 `--locked` 检查，不会静默跟随根 workspace 漂移。
- Web `debug.html` 与桌面 `desktop-debug` feature 提供统一的运行时快照、
  语义树查询/过滤、按需帧统计、脏区和 action trace。
- 调试动作参数按 `ActionSpec` 严格校验；额外字段、缺参和错类型在产生命令前
  整次拒绝，事件/命令敏感值不会进入调试轨迹。
- 新增平台 runbook、示例索引与最小自定义 Widget 教程。

## 重点：性能与质量门禁

- 1080p 全量/局部帧基准拆开渲染、脏区、上传与 Present；D3D11 与 Soft 两条
  路径都有 JSON/文本基线和 `-Strict` 预算。
- Win32 forced-soft partial 只清屏并重绘裁剪后的脏矩形；静态帧零重绘。
- 图集压力、LRU/驱逐/重光栅化、文本布局分配次数和事件派发分配都有回归守卫。
- DWM 合成完成回执继续标记为 **Unavailable**；不把 Present 返回冒充合成完成。
- `scripts/gate.ps1 -WebSmoke` 对真实 Chrome 要求严格末行
  `WEB SMOKE: PASS`，并追加模板生命周期 smoke；失败时保留完整
  `target/web-smoke.log` 供 CI artifact 排查。

## Web A11y 2.0：默认关闭的实验切片

`web-editable-mirror` 是 0.12 的实验特性，**默认关闭**，不替换发布路径：

- 一个非敏感、启用、未只读、声明 `set_text` 的单行 `TextInput` 或多行
  `TextArea` 可以由 `contenteditable="plaintext-only"` ARIA 镜像持有唯一真实焦点；
  密码和不兼容焦点回退隐藏原生代理。
- 真实 Chrome 覆盖 ASCII、Backspace、Unicode、composition、Enter 规则、
  全选替换、单/多行切换、合法 U+200B 保留、敏感值零泄漏、DOM 篡改恢复和
  `dispose()`。
- 真实外部 `Ctrl+V` 只插入一次；`Ctrl+Z` / `Ctrl+Y` 使用框架快捷键栈。
  CRLF、CR、U+2028、U+2029 在剪贴板边界统一为 LF。
- Firefox 159 与 WebKit 27.2 通过单/双实例及多行 DOM 编辑阶段。
- 真实 NVDA 2026.2 对多行镜像完成“正文/AX 变化 + UIA `SetFocus()` 后播报”
  机器双断言；这仍不是人耳主观听感验收。
- `www/pkg-a11y-editable` 是独立实验产物，不进入 release wasm 预算矩阵。

### 明确边界

- 跨引擎真实 IME composition：**NOT VERIFIED**；Chrome/CDP 组字证据不等于
  Firefox/WebKit 的真实 OS 输入法候选窗。
- 跨引擎真实剪贴板：**NOT VERIFIED**。
- Safari/macOS：**OUT OF SCOPE**。
- 真人读屏器主观走查：**NOT RUN**；机器 AXTree、UIA 与语音事件不是同一件事。
- 镜像拖放、完整角色替换：未接入/未完成。
- 因此本版不得表述为“M5 已全部完成”。默认发布路径仍是隐藏原生 IME 代理。

## 兼容性

- MSRV 保持 Rust `1.92`。
- 本版是 0.11.0 之后的 minor 版本；公开 API 兼容性由
  `cargo semver-checks check-release --workspace --baseline-rev v0.11.0`
  校验。
- `y901` 仍是单一入口；`y901-extras` 继续承载终端扩展并作为长期维护包。
- 需要复杂文本时显式启用 `shaping`；需要 Web ARIA 时显式启用 `a11y`；
  `web-editable-mirror` 只用于实验验收。

```toml
[dependencies]
y901 = "0.12.0"

# 可选
y901 = { version = "0.12.0", features = ["shaping", "a11y"] }
```

> `0.12.0` 已上传 crates.io；上面的 registry 版本可直接使用。

## 验证

发布前在最终候选树执行：

```powershell
cargo fmt --all -- --check
pwsh -NoProfile -File scripts/check-version-consistency.ps1
pwsh -NoProfile -File scripts/test-ci-static-guards.ps1
pwsh -NoProfile -File scripts/check-doc-links.ps1
pwsh -NoProfile -File scripts/check-test-inventory.ps1
pwsh -NoProfile -File scripts/gate.ps1 -Online -WebSmoke -ReleaseEvidence
pwsh -NoProfile -File scripts/web-editable-smoke.ps1
pwsh -NoProfile -File scripts/web-cross-browser.ps1 -AllowSkip
```

代码候选 `be8634e` 的已归档证据：

- Windows：`2165 passed / 0 failed / 97 ignored / 266 targets`，
  `--include-ignored` `2262 passed`，`WORKTREE_DIRTY=0`。
- Linux：`2105 passed / 0 failed / 40 ignored / 266 targets`，15/15 步
  `EXIT_0`、`SKIP_COUNT=0`、`WORKTREE_DIRTY=0`。
- Chrome Web smoke：末行 `WEB SMOKE: PASS`，敏感样例日志扫描通过；CDP 探针会把
  目标页置于前台并关闭后台节流，首个 HiDPI 页面超时时会重开浏览器复测一次。
- Win32 UIA 原生弹层：2026-12-07 在当前 HEAD、干净树上串行运行 9 条真实窗口测试，
  **9/9 PASS**，证据为 `docs/evidence/a11y-smoke-2026-12-07.log`。
- GitHub CI：运行 `47800292132`（`3c5fec7`）全部 job 成功；gate 结论捕获与
  模板 wasm-bindgen 选择自测的 CI 环境差异均已修复。
- 实验可编辑镜像：末行 `WEB EDITABLE MIRROR SMOKE: PASS`。
- Firefox 159 / WebKit 27.2：`PASS (NON-RELEASE; skipped optional stages)`；
  跨引擎真实 IME composition、跨引擎真实剪贴板与真人读屏器主观走查仍是
  明确未验收项。

最终 Windows 计数以
[`numbers-v0.12.0-release-snapshot.txt`](evidence/numbers-v0.12.0-release-snapshot.txt)
为准，Linux 以 `docs/evidence/linux-numbers.txt` 为准；发布时 inventory 为
**230 binaries / 2253 tests**。工作区的 `numbers.txt` 与 `test-inventory.txt`
会随 0.13 工作树继续更新，不再代表 0.12 发布快照；历史 0.11.0 发布数字继续保留在
[`numbers-v0.11.0-release-snapshot.txt`](evidence/numbers-v0.11.0-release-snapshot.txt)，
不得混写成 0.12 值。

## 发布结果

- crates.io：12/12 crate 均为 `0.12.0` 且 `yanked=false`；
  [publish](evidence/publish-v0.12.0-2026-12-07.log)、
  [registry API](evidence/crates-io-v0.12.0-2026-12-07.log)。
- 下游 consumer：仓库外工程从 crates.io 解析 `y901 = "0.12.0"` 并编译通过；
  [consumer](evidence/downstream-consumer-v0.12.0-2026-12-07.log)。
- docs.rs：12/12 crate 的 `0.12.0` 页面返回 HTTP 200；
  [docs.rs](evidence/docsrs-v0.12.0-2026-12-07.log)。
- GitHub Release：`v0.12.0` 已发布，不是 draft/prerelease；
  [Release](https://github.com/901548/y901/releases/tag/v0.12.0)、
  [验证证据](evidence/github-release-v0.12.0-2026-12-07.log)。
