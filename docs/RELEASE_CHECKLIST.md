# Y901 发布检查清单

本清单用于创建和推送发布 tag 前的最终门禁，也用于人工确认哪些项目已经
验证、哪些仍是 **NOT VERIFIED**。它不自动执行发布；实际发布由人工在
annotated tag、干净工作树和 crates.io 凭据齐备后运行
`scripts/publish-crates.ps1`。

> 当前仓库有 13 个 workspace crate：`0.15.0` 发布时为 12 个，随后加入实验性
> `y901-backend-wayland`。当前工作树是 `0.16.0` 发布；下面未标记
> “0.15 历史签核”的门禁均按当前 13-crate 范围执行。

## 1. 版本与范围

- [ ] Workspace 版本、全部 13 个 workspace crate 版本、内部 path 依赖约束、根
      `Cargo.lock` 与 `templates/y901-app/Cargo.lock` 一致。
- [ ] `templates/y901-app/Cargo.toml` 的 `y901` 依赖版本与 workspace 一致。
- [ ] [CHANGELOG.md](../CHANGELOG.md)、
      当前目标版本的 `docs/RELEASE_NOTES_vX.Y.Z.md` 与
      `docs/MIGRATION_X.Y.md` 已更新并标明发布状态
      （`0.16.0` 文件为 [RELEASE_NOTES_v0.16.0.md](RELEASE_NOTES_v0.16.0.md)
      与 [MIGRATION_0.16.md](MIGRATION_0.16.md)）。
- [ ] [STATUS.md](STATUS.md) 与 [RELEASE_NOTES_v0.16.0.md](RELEASE_NOTES_v0.16.0.md)
      准确记录当前发布版本与上一版 `0.15.0`；发布证据以实际 crates.io/docs.rs 为准。
- [ ] 没有临时 spike、target、日志、截图、个人环境文件或生成物进入提交范围。
- [ ] 仓库收敛 policy 与 [ARCHITECTURE_BLOCKS.md](ARCHITECTURE_BLOCKS.md) 一致；
      历史 Demo/探针证据明确归档在 `v0.14.0`，没有声称仍在当前树。

## 2. API、SemVer 与 MSRV

- [ ] 公共 API 分级与 [API_STABILITY.md](API_STABILITY.md) 一致；实验性
      `y901::app`、Web editable mirror 等没有写成稳定承诺。
- [ ] 破坏性或需要迁移的变更在当前目标版本的
      `docs/MIGRATION_X.Y.md` 中有明确条目。当前版本见
      [MIGRATION_0.16.md](MIGRATION_0.16.md)（新增枚举变体、`FlexItem` 字段等）。
- [ ] Workspace MSRV 仍为 Rust `1.92`；`rust-toolchain.toml` 与 manifest
      `rust-version` 一致。
- [ ] 真实公共 API diff：`scripts/check-semver-bump.ps1` 在 `cargo-semver-checks`
      可用时逐 crate 运行 `--all-features --release-type patch`，避免 0.x minor
      升级被工具按 major change 跳过全部 lints，并同时识别 subject `!` 与
      commit body `BREAKING CHANGE:`。Release Readiness preflight 用
      `-RequireApiDiff` 强制：缺少工具、工具错误或 API 破坏但版本未升到允许破坏的
      级别都会失败；本地缺工具时仅打印 **NOT VERIFIED** 警告，不能当作通过。
- [ ] 当前 `0.16.0` 相对 `v0.15.0` 的破坏性 API diff 精确覆盖迁移说明：
      `y901-ui`、`y901-runtime`、`y901-backend-web`、`y901-widgets` 四项已分别
      记录于 [MIGRATION_0.16.md](MIGRATION_0.16.md) §3.5；新增
      `y901-backend-wayland` crate 无基线并单独记录，不得误报为已比较。
- [ ] `scripts/check-version-consistency.ps1` 与
      `scripts/check-semver-bump.ps1 -RequireApiDiff` 通过。

## 3. 构建、测试与静态检查

所有 Cargo 命令使用独立 target 目录与 `--locked`；CI 不比较本机绝对时间。

```powershell
cargo fmt --all -- --check
cargo check --locked --workspace --all-targets
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace --lib
cargo test --locked --workspace --doc
cargo test --locked -p y901-render --lib --features shaping
cargo test --locked -p y901-backend-win32 --lib --features shaping
cargo test --locked -p y901-backend-win32 --lib --features a11y
cargo test --locked -p y901 --lib --features shaping
cargo test --locked -p y901 --lib --features a11y
cargo test --locked -p y901 --test app_runtime_loop
cargo test --locked -p y901 --test widget_layout_render
cargo test --locked -p y901 --test text_shaping_raster --features shaping
cargo test --locked -p y901 --test reconcile_event_robustness
cargo test --locked -p y901-render --test golden_contracts --features shaping
cargo test --locked -p y901-render --test font_robustness --features shaping
cargo test --locked -p y901-ui --test robustness
cargo test --locked -p y901-shell --test no_c_deps
$env:RUSTDOCFLAGS = '-D warnings'
cargo doc --locked --workspace --no-deps
```

- [ ] 以上命令退出码均为 0；不存在被忽略但宣称通过的失败。
- [ ] 确定性鲁棒性语料（layout/text/event/font）覆盖 P12.5 的 fuzz 替代范围，
      且没有 panic/越界；若新增真实 fuzz target，必须单列它与本语料的区别。
- [ ] `cargo bench --locked -p y901 --bench framework --features shaping -- --smoke`
      可运行；基线与环境记录在 [PERFORMANCE.md](PERFORMANCE.md)。
- [ ] `git diff --cached --check` 与 `git diff --check` 通过（发布提交无空白错误）。

## 4. 平台矩阵

- [ ] Windows：fmt/check/clippy/单测/集成/golden/鲁棒性、shaping、UIA 功能单测、
      DirectWrite fixture 测试通过。
- [ ] Linux/X11：check/clippy/单测/shaping/a11y 与 X11 编译通过。
- [ ] WASM：`cargo check --workspace --all-targets --target wasm32-unknown-unknown`
      与 feature 矩阵通过。
- [ ] `scripts/check-feature-graph.ps1 -SelfTest` 与 `-RequireWasm` 通过（179 项检查；完整
      feature-key 白名单、无 feature cycle、默认依赖隔离、`docs/FEATURES.md` §2
      覆盖与 WASM 不拉原生后端；CI/Release 缺 wasm target 直接失败）。
- [ ] 平台状态与 [PLATFORMS.md](PLATFORMS.md) 一致：Windows T1、Linux/X11 T2、
      Linux 原生 Wayland（Experimental，opt-in）、Web T3；macOS 明确不支持。
- [ ] 以下项目若本轮未重跑，明确记录 **NOT VERIFIED**：真实 GPU/D3D11/EGL/
      WebGL2、真实 X11、多屏 DPI、Windows Narrator/UIA、Linux Orca/AT-SPI、
      真实浏览器/IME/读屏器与性能验收。

## 5. Feature 与依赖隔离

- [ ] `default` feature 仍为空；没有意外新增默认依赖。
- [ ] `shaping` 经 `y901` → `shell` → render/Win32/X11/Web 转发；`webgl` 与
      `web-editable-mirror` 仅影响 Web 目标。
- [ ] `terminal` 仍隔离 PTY/VT；`a11y` 仅由显式 feature 拉入 AccessKit。
- [ ] [FEATURES.md](FEATURES.md) 与各 manifest 的 feature 声明一致。
- [ ] `scripts/check-architecture.ps1` 通过，生产依赖白名单没有未解释的边。

## 6. 字体 fixture、许可证与哈希

- [ ] `crates/y901-render/testdata/fonts/SHA256SUMS` 覆盖全部 19 个字体
      payload，且 `test_fonts` fixture 测试校验通过。
- [ ] `LICENSE-DejaVu.txt`、`LICENSE-OFL-1.1.txt` 与
      `testdata/fonts/README.md` 记录来源、生成方式、版权和用途。
- [ ] 测试只使用仓库内固定字体，不依赖宿主系统字体；没有把系统字体复制品
      加入 fixture。
- [ ] 源码/文档中没有个人绝对路径、临时凭据、token、私钥或机器配置。
      标准 OS 路径仅作为说明或通过环境变量构造。

## 7. 依赖、许可证与安全

- [ ] `cargo deny --locked --all-features check` 通过；`deny.toml` 的 3 条维护性
      ignore 与 [DEPENDENCIES.md](DEPENDENCIES.md)、`SECURITY.md` 及 CI/Release
      `cargo audit` 一一对应，未把 ignore 写成“无公告”。
- [ ] 依赖来源只允许 crates.io；未知 git/registry 被拒绝。
- [ ] `fontdb 0.24` 为仅 Linux、纯 Rust、关闭默认 feature 的已记录依赖；
      没有引入 C/C++ build script 或未白名单 `-sys`。
- [ ] 零 C 守卫和 [ZERO_C_PROOF.md](ZERO_C_PROOF.md) 的口径一致：零 C 指不编译
      C/C++ 源码，不是运行时无系统库。
- [ ] [SECURITY.md](../SECURITY.md) 与当前 CI 的 `cargo-deny`（`--all-features --locked`）
      流程一致；`scripts/check-release-governance.ps1 -SelfTest`/正式扫描通过。

## 8. 文档与开发者体验

- [ ] [docs/README.md](README.md) 的链接全部存在；
      `scripts/check-doc-links.ps1` 与 `scripts/check-release-governance.ps1`
      的发布入口版本基线/索引检查通过。
- [ ] Getting Started、Installation、Architecture、App、Window、Layout、
      Widget、Typography、Text Editing、Renderer、Runtime、Backend、
      Accessibility、Feature、Migration、Troubleshooting 与 Platform Matrix
      均有入口且与代码一致。
- [ ] 没有把 experimental API 描述为稳定 API，没有把编译通过描述为运行时支持。
- [ ] `docs/runbooks/web.md` 的路径与链接已检查；历史
      `docs/CROSS_PLATFORM_PLAN.md` 已从当前仓库移除，相关说明应指向
      `v0.14.0` 归档而不是保留死链接。
- [ ] `cargo doc --locked --workspace --no-deps` 在 `RUSTDOCFLAGS=-D warnings`
      下通过；13 个 crate 均有合理的 `[package.metadata.docs.rs]`。

## 9. Web 构建与性能基线

- [ ] 安装匹配版本 `wasm-bindgen-cli`（当前 `0.2.129`）后执行
      `scripts/web-build.ps1 -Profile release -A11y -Shaping -WebGl`。
- [ ] 4 个发布 bundle 均通过硬预算（1.75 / 2.1 / 2.5 / 1.9 MiB），release
      构建默认启用 `LTO=fat` 与 `codegen-units=1`；预算按 2026-12-26 的
      0.16 实测基线重设，不沿用 0.15 的旧预算数字。
- [ ] `www/pkg-a11y-editable` 明确标为实验性、不入发布预算矩阵。
- [ ] `-Profile release -DevTools` 被拒绝，调试导出不会进入发布产物。
- [ ] 性能基线记录环境、命令、迭代数；本轮未测真实 GPU/浏览器帧时间时明确
      标记 **NOT VERIFIED**。

## 10. 打包与发布就绪

- [ ] `scripts/check-packaging.ps1 -Online` 对 13 个 crate 全部通过，
      且打包产物不包含测试 target、日志或本机路径。
- [ ] `.github/workflows/release.yml` 可手动或 tag 触发，校验干净树、版本、
      annotated tag、测试、clippy、rustdoc、feature、deny、打包与 Web 预算；
      它**不自动发布**。
- [ ] 实际发布顺序与 [CRATES_IO.md](CRATES_IO.md) 一致：
      `y901-core → y901-ui → y901-render → y901-a11y → y901-widgets →
      y901-runtime → y901-extras → y901-backend-win32 → y901-backend-x11 →
      y901-backend-wayland → y901-backend-web → y901-shell → y901`。
- [ ] 创建 annotated tag `vX.Y.Z` 且 tag 指向候选提交；真发布前工作树干净。
- [ ] 发布后核对 crates.io 未被 yank、docs.rs 构建、独立消费者编译与 GitHub
      Release 记录：下一次发布需确认 13/13 crate；`0.15.0` 的历史结果是当时
      12/12 未被 yank、12/12 docs.rs 构建成功、registry 消费者 4/4 通过，
      GitHub Release `v0.15.0` 已创建。

## 11. 签核记录

以下签核表是 **0.15.0 历史记录**（12-crate 工作区），不是当前 13-crate
0.16.0 的验证结果：签核日期 2026-12-20（Windows 11 x86_64，Rust `1.92.0`，
独立外部 target 目录；已创建 annotated tag `v0.15.0` 并发布 12/12 crate）。

| 项目 | 结果 | 证据/命令 | 备注 |
|---|---|---|---|
| 版本与 Git 基线 | PASS | `check-version-consistency.ps1` exit 0（12 crate + 模板锁文件）；`check-semver-bump.ps1` exit 0；`git diff --check` exit 0 | annotated tag `v0.15.0` 已推送；`main` 与 `origin/main` 一致；tag 触发的 Release Readiness 6/6 job 通过 |
| API/SemVer/MSRV | PASS WITH CAVEATS | `cargo semver-checks --workspace --all-features --baseline-rev v0.14.0` exit 0；Rust `1.92.0`，`rust-version = "1.92"` 一致 | 0.14→0.15 为 0.x breaking-allowed minor，semver-checks 跳过 253 项检查；迁移项见 `MIGRATION_0.15.md` |
| 单元/集成/golden/鲁棒性 | PASS | `cargo test --workspace --lib`：2238 passed / 0 failed / 4 ignored；`--doc`：13 passed；集成 8、golden 6、字体鲁棒 4、UI 鲁棒 2、no-C 1；shaping/a11y/UIA feature 测试全部通过 | 未执行真实设备/浏览器/读屏器手工验收 |
| clippy / rustdoc / feature graph | PASS | Windows 与 Linux target `clippy --all-targets -- -D warnings` exit 0；`RUSTDOCFLAGS=-D warnings cargo doc` exit 0；feature 组合与 wasm32 编译矩阵 exit 0；`check-feature-graph.ps1` 102 checks/12 crates；`check-doc-links.ps1` exit 0 | Linux target 为编译/静态检查；Linux 运行时未在本机执行 |
| 依赖与许可证（cargo-deny） | PASS | `cargo deny --offline --all-features check` exit 0（advisories/bans/licenses/sources ok）；`cargo audit --no-fetch --stale` exit 0，0 vulnerability、6 条已记录 unmaintained warning | 与 `deny.toml` 的 6 条 ignore 及 `DEPENDENCIES.md` 一一对应；离线 advisory DB |
| 打包与发布产物 | PASS | `check-packaging.ps1` 12/12 crate 可打包；`publish-crates.ps1` 按依赖序上传 12/12；crates.io API 复核 12/12 为 `0.15.0` 且未 yank；registry 消费者 4/4 检查通过 | annotated tag `v0.15.0` 已创建并推送；docs.rs 构建成功 |
| Web 预算 | PASS | `web-build.ps1 -Profile release -A11y -Shaping -WebGl` exit 0；4 个 bundle 为 1,325,110 / 1,619,034 / 2,005,987 / 1,391,921 B，均低于预算 | 基线记录见 `PERFORMANCE.md` |
| 真实平台/读屏器验收 | NOT VERIFIED | 未运行真实 GPU/D3D11/EGL/WebGL2、X11、浏览器/IME、Windows Narrator/UIA、Linux Orca/AT-SPI 手工测试 | 编译与单测结果不能替代真实平台验收 |

## 12. 0.16.0 发布验证快照（2026-12-26）

以下记录是 **0.16.0 发布前**的当前源码直接验证快照；干净提交、annotated tag
与托管 CI 环境上的最终确认及发布后核查结果见 §13。

| 项目 | 结果 | 当前工作树证据 | 备注 |
|---|---|---|---|
| 版本与范围 | PASS | `check-version-consistency.ps1` exit 0；13 个 workspace crate、冻结 lock 与模板一致 | 快照在发布元数据提交前采集；发布后结果见 §13 |
| API/SemVer/MSRV | PASS WITH CAVEATS | `check-semver-bump.ps1 -RequireApiDiff` exit 0；12 个既有 crate × 223 checks；MSRV 1.92 一致 | 4 个 crate 的破坏项已入 `MIGRATION_0.16.md`；新 Wayland crate 无基线 |
| 单元/集成/golden/鲁棒性 | PASS | workspace lib `3159 passed / 0 failed / 4 ignored`；integration 8、golden 10、font robustness 4、UI robustness 2、zero-C 1；shaping/a11y 特征测试全部通过 | 真实设备/平台手工验收未执行 |
| 静态检查与编译矩阵 | PASS | fmt、check、clippy `-D warnings`、17 doctests、rustdoc `-D warnings` exit 0；WASM 全目标与 feature 矩阵、Linux/X11 cross-check、Wayland compile-only、模板 native/wasm 检查通过 | Linux/Wayland/WASM 为编译检查，非运行时验收 |
| Fuzz 与鲁棒性 | PASS WITH CAVEATS | `scripts/fuzz-smoke.ps1` 3 passed；fuzz target clippy exit 0；`check-feature-graph.ps1` 125 checks / 13 crates | 真实 libFuzzer campaign 未运行（**NOT VERIFIED**） |
| 依赖/许可证/安全 | PASS WITH CAVEATS | 离线 `cargo deny --locked --all-features check` exit 0；`cargo audit` 1662 advisories / 203 deps / 0 vulnerabilities；secret 与绝对路径扫描通过 | 在线 RustSec 刷新因 `Connection was reset` 失败；4 处预期测试常量命中位于 smoke 测试/页面 |
| 打包与发布顺序 | PASS | `check-packaging.ps1` 13/13 crate 通过；4.05 MiB 归档内容审计通过；发布顺序与 `publish-crates.ps1`/`CRATES_IO.md` 一致 | 发布时 Release Readiness 6/6 通过（见 §13） |
| Web release 预算 | PASS | `web-build.ps1 -Profile release -A11y -Shaping -WebGl` exit 0；1,582,476 / 1,919,322 / 2,208,175 / 1,678,258 B | 构建默认 `LTO=fat` + `codegen-units=1`；预算 1.75 / 2.1 / 2.5 / 1.9 MiB |
| 文档/性能 | PASS | 文档链接 111 files / 629 links（542 local / 87 external）；文档一致性、15 项 benchmark smoke 与 fixture 17 payload 校验通过（0.16 快照；随后工作树增至 19） | 真实浏览器/GPU/性能验收仍 **NOT VERIFIED** |
| 托管 CI/真实平台 | PASS（托管 CI）/ NOT VERIFIED（真实平台） | Release Readiness 6/6 job 通过（见 §13）；真实 GPU、X11/Wayland 桌面、系统 IME、Narrator/Orca/浏览器读屏器与 Chrome e2e 未执行 | 不得用编译或本机单测替代 |

## 13. 0.16.0 发布结果（2026-12-26）

| 项目 | 结果 | 证据 |
|---|---|---|
| 版本、tag 与托管 CI | PASS | annotated tag `v0.16.0` 指向 `05f456ba0631177a9f12a22213d21d980d37b756`；tag 触发的 Release Readiness 6/6 job 通过（preflight、deny、Windows、Linux/X11、Web bundle、crate packaging readiness） |
| crates.io | PASS | 13/13 crate `0.16.0` 已按依赖顺序上传；API 复核均存在且未被 yank（上一版 `0.15.0` 为 12/12） |
| docs.rs | PASS | 13/13 crate 的 `0.16.0` `status.json` 均报告 `doc_status: true` |
| Registry 消费者 | PASS | `scripts/check-consumer.ps1 -Version 0.16.0` 4/4 通过（prelude/components、shaping、a11y、terminal；非 path 依赖） |
| GitHub Release | PASS | `v0.16.0` 已创建：<https://github.com/901548/y901/releases/tag/v0.16.0> |
| 真实平台/读屏器 | NOT VERIFIED | 真实 GPU/D3D11/EGL/WebGL2、实体 X11/Wayland 桌面、系统 IME、Narrator/Orca/浏览器读屏器、真实浏览器与性能验收仍未执行 |
