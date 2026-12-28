# 安全策略

## 支持范围

Y901 目前处于 **0.x 实验阶段**。安全修复只保证打在**最新发布版**上
（crates.io 最新发布为 `0.16.0`；上一版为 `0.15.0`）。更早的版本请先升级。

## 报告漏洞

**请不要开公开 issue。** 用 GitHub 的私密渠道：

- 私密报告：在 https://github.com/901548/y901 的 **Security → Report a vulnerability**
  提交（GitHub Private Vulnerability Reporting）。
- **兜底**：若该入口对你不可见（维护者可能尚未在仓库设置里开启），请开一个标题为
  `[SECURITY]`、正文不含漏洞细节的 issue，维护者会用私密渠道联系你。
  目前仓库未公开邮箱，因此 issue 是唯一兜底通道。

报告里请包含：

1. 受影响的 crate 与版本（`y901` / `y901-*` + 版本号）；
2. 最小复现（代码片段或仓库链接）；
3. 影响面（能读到什么、能执行什么、是否需要本地交互）；
4. 你希望公开的时间点（如有）。

## 响应流程

维护者收到私密漏洞报告，或收到标题为 `[SECURITY]` 且正文不含漏洞细节的转介
issue 后，会尽力通过可用的私密渠道确认并跟进：

1. **初判与复现**：核对受影响 crate/版本、最小复现、影响面与公开时间诉求，
   判断是否属于安全漏洞，并尝试在私密渠道复现。
2. **影响评估与修复**：评估受影响版本、规避或缓解方式、修复范围与回归测试
   需求；若确认是漏洞，在修复或缓解准备期间避免公开利用细节。
3. **发布与协调披露**：修复通过发布门禁后随最新版发布，并按报告者意愿协调
   公开时间与致谢方式；必要时通过 GitHub Security Advisory 记录。
4. **未修复或无法复现**：说明结论、限制与可行的缓解建议，保留复现材料；不把
   未确认的报告当作已修复，也不承诺无依据的时间表。

本流程不承诺固定的确认、修复或公开时限；支持范围仍仅覆盖最新发布版。在修复
发布或缓解措施得到确认前，不应把问题描述为已解决。若私密入口不可用，请只用
`[SECURITY]` issue 建立联系，不要把漏洞细节、利用代码或敏感数据贴到公开 issue。

## 已知的非安全问题（不属于漏洞）

以下都是**设计取舍**，已在文档里写明，不要当漏洞报：

| 现象 | 说明 |
|---|---|
| 渲染需要 GPU（Win32 D3D11 路径） | 没有 D3D11 设备时部分测试/路径不可用；这是平台能力问题，不是安全问题 |
| X11 通过系统 ABI 调接口 | 不编译 C 源码，但运行时可通过 dlopen 使用系统 Xlib/EGL/GLES；见 `docs/ZERO_C_PROOF.md` |
| 剪贴板/密钥模块按平台能力工作 | 平台不支持时返回明确错误，不静默降级 |
| `#![deny(missing_docs)]` 之外的 API 变动 | 0.x 语义允许 minor 版本里破坏性变更，见 README |

## 已知未修复风险与限制

以下事项是截至本策略更新时仍未关闭的供应链风险或验证边界，不等同于“已确认
未修复漏洞”清单，也不构成“零漏洞”声明。

- **第三方 AT-SPI 端口**：Linux `unix-atspi` 通过 Cargo 包别名精确固定使用
  `nexaccess-unix 0.3.11`（基于 `zbus 6.9.0`），它不是 AccessKit 官方发布。
  已有 API 兼容、许可证与自动化 AT-SPI 冒烟记录，但来源/维护状态的持续复核与
  官方实现回切尚未完成；必须保持精确版本，出现安全公告、来源变化或维护停滞时
  重新审计。自动化 AT-SPI 冒烟不等于真实 Orca、GNOME 或 KDE 验收。
- **已接受的维护性依赖风险**：当前在 `deny.toml` 中显式忽略
  `RUSTSEC-2026-0192`（`ttf-parser 0.25.1`）、`RUSTSEC-2026-0206`
  （`rustybuzz 0.20.1`，仅 `shaping` feature）和 `RUSTSEC-2026-0441`
  （`pin-utils 0.1.1`，间接宏依赖）。这些是维护性公告而非已确认安全漏洞。
  Y901 不主动联网下载字体，但系统字体或调用方显式传入的 bytes 仍会进入字体
  解析与整形路径；显式 bytes 调用方应将输入视为不可信，并自行限制大小、来源与
  资源预算。上述依赖出现实际安全公告，或新增远程字体/上传场景时应重新评估。
- **验证与审计边界**：2026-12-27 的 `cargo deny` / 在线 `cargo audit` 结果只是
  本地记录（0 vulnerability 结论依赖当时在线 advisory 数据库与显式 ignore），
  GitHub 托管 CI 结果仍待复核，在线刷新依赖网络。当前只有 fuzz smoke，尚未完成
  持续 libFuzzer 与 Miri；凭据/路径卫生检查是模式扫描而非绝对证明；平台 FFI 的
  `unsafe` 错误分支及真实设备行为仍需持续审计。

## 依赖与供应链

- CI 的 `Dependencies / licenses` job 与 Release Readiness 的
  `Dependencies and licenses` job 通过 `cargo-deny` 检查 advisory、license、ban
  与 source，配置为 `--all-features --locked`；`deny.toml` 的
  `[graph] all-features = true` 也会覆盖可选依赖。主 CI 与 Release Readiness
  的 `RustSec advisory audit` job 运行 `cargo audit -D warnings`，并显式沿用
  同一组 ignore。`deny.toml` 记录当前 3 条已接受评估的维护性 advisory
  （`RUSTSEC-2026-0192` / `-0206` / `-0441`）；这只表示策略已记录，不是“零
  漏洞”声明。新增 advisory 或调整 ignore 时，必须同步更新 `deny.toml`、
  `docs/DEPENDENCIES.md`、`SECURITY.md` 与两处 workflow（静态一致性由
  `scripts/check-release-governance.ps1` 校验），并在发布前复核。
- **RUSTSEC-2026-0724 已解除（2026-12-27）**：在线 RustSec 刷新暴露
  `zbus 5.19.0` 的本地 DoS 漏洞后，`y901-a11y` 通过 Cargo 包别名保持源码路径
  `accesskit_unix` 不变，实际固定使用 crates.io 上的 API 兼容端口
  `nexaccess-unix 0.3.11`（基于 `zbus 6.9.0`）。旧 `zbus 5.19.0` 及
  `zvariant` / `zvariant_derive` / `zbus_names` 已从锁文件清除，相关
  `RUSTSEC-2026-0370` / `-0371` / `-0372` ignore 也一并移除。2026-12-27 本地
  `cargo deny --locked --all-features check` 与在线 `cargo audit -D warnings`
  记录通过；GitHub 托管 CI 尚未复核。
- **替代依赖的供应链边界**：`nexaccess-unix` 是第三方社区维护的固定版本端口，
  不是 AccessKit 官方发布；必须保持精确版本固定（`=0.3.11`），发布前复核来源、
  许可证与变更，并在官方 AccessKit 支持 `zbus >= 6.9` 后评估回切。自动化
  AT-SPI 冒烟已通过，但不等于 Orca 真人读屏器或真实 GNOME/KDE 会话验收。详见
  [docs/DEPENDENCIES.md](docs/DEPENDENCIES.md)。
- 零 C/C++ 源码编译守卫：`crates/y901-shell/tests/no_c_deps.rs`（黑名单 crate、
  `-sys` 白名单与 `build.rs` 源码扫描）。`windows-sys` 等平台绑定是白名单例外，
  不编译 C/C++ 源码。
- `scripts/check-feature-graph.ps1` 校验默认依赖图、feature 转发和 wasm 平台隔离；
  `scripts/check-packaging.ps1` 校验 13 个 crate 的打包产物。
- 发现依赖安全问题时请同时提供 `Cargo.lock` 版本、受影响 crate 和可复现路径；
  不要在公开 issue 中粘贴未修复漏洞的利用代码。
