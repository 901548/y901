# 依赖决策记录

> 只记录**需要解释**的依赖。普通依赖见各 `Cargo.toml`。
> 审计方式：CI 使用 `cargo deny --all-features check`（由 `deny.toml` 汇总
> advisories、licenses、bans 与 sources）；有网络时辅以 `cargo audit`。两者
> 都不只是“没有告警”：`deny.toml` 对已知的 6 条维护性公告逐条记录 ignore
> 理由与重新评估条件。
>
> **2026-12-10 锁文件卫生**：根锁文件与 Workbench 锁文件已把已 yank 的
> `serde 1.0.229` / `serde_core` / `serde_derive` 升到 `1.0.230`，
> `pin-project-lite 0.2.17` 升到 `0.2.19`（均为兼容补丁升级）。
> `deny.toml` 中已不存在的 `RUSTSEC-2017-0008` 豁免已删除；
> `cargo deny --offline check` 输出 `advisories ok, bans ok, licenses ok,
> sources ok`。在线 advisory DB 刷新仍受 GitHub 网络影响，发布前需重跑在线检查。

## `fontdb 0.24.0` —— Linux 系统字体发现（仅 `y901-backend-x11`）

**状态**：纯 Rust，MIT/Apache-2.0 兼容，当前在允许许可证集合内；不是 C/C++
依赖。仅作为 `x86_64-unknown-linux-gnu` 目标的 `y901-backend-x11` 传递依赖
出现，默认构建的 Windows/WASM 依赖图不包含它。

**为什么引入**：P2.3 Linux FontLocator 需要枚举字形目录、解析 face collection
与读取字体元数据。`fontdb` 使用 `ttf-parser` 而不是 FreeType/Fontconfig，并且
在 manifest 中关闭默认 feature、只启用 `std` 与 `fs`，避免额外系统探测或
`memmap` 路径。它还引入纯 Rust 的 `slotmap` 与 `tinyvec` 传递依赖。

**当前边界**：`LinuxFontLocator` 是 `y901-backend-x11` 的私有模块，已接入
X11 生产软后端的启动扫描与弹层/DPI 重建缓存路径，只构建请求字族与
`FontPolicy` 回退字族的 catalog；目录构建失败时回退旧的
`resolve_font_path` / `platform_fallback_paths` 路径。系统字体热刷新与运行期
`set_font` 已接线；真实 Linux 桌面运行时验收与跨平台 fallback 验收仍未完成
（**NOT VERIFIED**）。

**重新评估条件**：升级 Rust MSRV、引入默认 feature（尤其是 fontconfig/C 绑定）、
需要支持不可信远程字体文件，或 `fontdb` 出现实际安全公告时重新审计。

## `ttf-parser 0.25.1` —— unmaintained

**状态**：`RUSTSEC-2026-0192`，作者不再维护。**不是漏洞**（`cargo audit` 退出码 0）。

**为什么钉死这个版本**：

- `y901-render` 的自研字形引擎用它解析 TTF 轮廓（`crates/y901-render/src/font_engine/`）；
  这是"零 C 依赖"承诺的关键一环 —— 换成 FreeType 就破了承诺。
- **攻击面是"本机字体文件"**（`C:\Windows\Fonts\` 下的系统字体），不是"远程恶意输入"。
- 当前**没有**接入远程字体预览或 SFTP 字体上传；字体路径来自 `Options.font` 或平台默认。

**重新评估的条件**（任一条成立就该重新评估，而不是继续"接受风险"）：

1. 接入**远程字体预览**（从网络拉字体字节）；
2. 接入**SFTP 字体上传**（用户上传任意字体文件）；
3. `ttf-parser` 出现**实际 CVE**（不只是 unmaintained）；
4. 需要解析不可信来源的字体（例如插件市场分发的字体包）。

**退路（B 方案，按成本递增）**：

1. `cargo vendor` 把 `ttf-parser 0.25.1` 源码收进仓库，锁定版本并**自己维护**；
2. 在 vendored 源码上打补丁：轮廓点数上限、嵌套深度限制、单字形解析超时
   （恶意字体最常利用的是"点数爆炸"导致的 CPU/内存耗尽，而不是内存越界）；
3. 迁移到另一个纯 Rust 解析器（工作量约 1–2 天，需要重跑全部字形像素测试）。

**当前结论：选 A（接受风险）**。理由：攻击面是本机系统字体；且 B 有明确退路，随时可切换。

## `serial 0.4.0` —— unmaintained（**已清除**，见本节末）

**状态**：`RUSTSEC-2017-0008`，2017 年起无人维护。

**为什么出现在审计里**：`cargo audit` 扫描整个 `Cargo.lock`，而 `serial` 是**历史解析残留**
（可能是早期接串口相关功能时引入的传递依赖），但 `cargo tree -i serial` 报告
`package ID specification 'serial' did not match any packages` —— **它不属于任何可达的 crate**。

**处理（实测，未成功清除）**：`cargo update` 之后 `Cargo.lock` 里**仍然有** `serial` 条目
（`grep 'name = "serial"'` = 1 处），`cargo tree -i serial` 依旧报告"不在依赖图里"。

也就是说：它是一条**不可达但被 lock 保留**的条目，`cargo update` 并不会清理它
（lock 会保留已解析过的包，除非它们不再被任何 manifest 需要且触发了重解析）。

**要真正清掉，需要**（未执行）：

1. 允许网络，用 `cargo update --precise` 重新解析整图；或
2. 找到引入它的 manifest（可能来自本仓库之外的工程），移除该依赖后再 update；或
3. 手动删除 lock 条目并 `cargo build` 让 cargo 重新生成（需网络校验）。

> **当前决策**：接受 lock 里的残留（不可达，不参与编译）。有网络环境时可用 `cargo update --workspace`
> 或手工删条目后重建锁文件。**不阻塞发布。**

**当前结论**：`serial` 只是审计输出里的噪声，**不属于任何会被编译的 crate**；
本轮**不强行清除**，因为 `cargo update` 会顺带升级 3 个依赖且需要联网下载，与"离线可复现"冲突。

> **2026-11-22 更新：已清除**。上面的"不可达残留"判断后来被证伪（它是 `portable-pty 0.8` 的必选依赖），
> 本轮把 `portable-pty` 升到 `0.9.0`：`serial*` / `termios` / `ioctl-rs` / `memoffset 0.6.5` 全部移出，
> 换成 `serial2`，`nix` 0.25 → 0.28。`cargo audit` 的 allowed warning 从 7 条降到 6 条。
> 详见文末「`serial 0.4.0` —— 已清除」一节。

## `rustybuzz 0.20.1` —— unmaintained（shaping feature 才引入）

**状态**：`RUSTSEC-2026-0206`（2026-07-11，上游停止维护）。**不是漏洞**：
`cargo audit` / `cargo deny check` 只报维护性警告。

**为什么仍然选它**：复杂文本（阿拉伯语连写、印度语系重组、连字/kerning）必须有
shaping 引擎。可选项只有三条路：

1. `harfbuzz-sys`：C++ 实现，直接破"零 C 依赖"守卫（黑名单里就有它）；
2. 自研 shaping：等于重写 HarfBuzz 的 OpenType 状态机，数月级工程且几乎必然更差；
3. `rustybuzz`：HarfBuzz 的**纯 Rust 移植**，复用我们已钉死的 `ttf-parser 0.25`，
   MIT 许可，API 与 HarfBuzz 对齐。

选 3。**攻击面**：字体字节来自本机（`Options.font` 或平台默认），不接远程字体；
shaping 只做字形映射，不执行字体里的 hinting 程序（`ttf-parser` 也不会）。

**它只影响启用了 `shaping` feature 的构建**：默认构建的依赖树里没有 `rustybuzz`，
`cargo audit` 的这条警告也只在开启该 feature 后才出现。

**重新评估的条件**（任一条成立）：

1. `rustybuzz` 出现实际 CVE（不只是 unmaintained）；
2. 出现维护中的纯 Rust 替代（例如上游恢复维护或社区接手的新 fork）；
3. 我们接入远程字体下载 / 用户上传字体（攻击面从"本机"变成"不可信输入"）。

**当前结论：接受**（与 `serial` / `ttf-parser` / `pin-utils` 同口径），
在 `deny.toml` 里显式 ignore 并在本节留痕。

## `zvariant` / `zbus_names` / `zvariant_derive` —— unmaintained（仅 `unix-atspi` feature）

**状态**：`RUSTSEC-2026-0370` / `-0371` / `-0372`（均 2026-10-16，上游停止维护）。
**都不是漏洞**，只是维护性警告。

**为什么在依赖树里**：无障碍桥的 Linux 实现走 AT-SPI，而 `accesskit_unix` 用 `zbus`
（纯 Rust D-Bus）。这三个 crate 是 `zbus` 的**类型/名字编解码层**，属于必然传递依赖。

**为什么接受**（而不是自己写 AT-SPI）：

1. AT-SPI 是一整套 D-Bus 接口（数十个接口、事件签名、对象树约定），
   手写等于重做一个 `accesskit_unix`；
2. 三者都是纯 Rust、无 C 依赖，不破零 C 守卫；
3. 它们只在**启用 `unix-atspi`** 的 Linux 构建里出现，默认构建的 `Cargo.lock` 与二进制不受影响。

**攻击面**：D-Bus 会话总线（本机），不是网络。

**重新评估的条件**：

1. `zbus` 迁到不再依赖被归档 `zvariant` 的版本（升级后顺手删 ignore）；
2. 任一 crate 出现实际 CVE；
3. 需要接远程/系统级 D-Bus（攻击面从会话总线扩大）。

**当前结论：接受**，已在 `deny.toml` 显式 ignore 并在本节留痕。

## 审计基线

### 当前门禁（2026-12-26）

```text
cargo deny --offline --locked --all-features check
  → advisories ok, bans ok, licenses ok, sources ok
  → exit code 0

cargo audit --no-fetch --stale --file Cargo.lock -D warnings
  （仅 ignore deny.toml 已记录的 6 条维护性公告）
  → loaded 1662 security advisories
  → scanning 203 crate dependencies
  → 0 vulnerabilities, exit code 0
```

本轮离线 advisory 数据库日期为 2026-12-19（commit
`5b2b7853b76ff541d8c5af72de0f8b919abed179`）。在线刷新尝试
`cargo deny --all-features check` 在拉取 RustSec 数据库时因
`Connection was reset` 失败（exit 1），因此本轮结果不能外推为“没有未来公告”；
发布前仍应在可联网环境刷新数据库并重跑。

`deny.toml` 的 `[graph] all-features = true` 强制把 `shaping`、`unix-atspi`、
`windows-uia` 等可选依赖也纳入检查；6 条 ignore 与 §`ttf-parser`/`rustybuzz`/
`zvariant` 的说明一一对应。

### 历史快照（2026-11-22，`cargo audit`）

```
cargo audit            # 2026-11-22，portable-pty 升到 0.9.0 之后
  → 0 vulnerabilities
  → 6 allowed warnings（ttf-parser / rustybuzz / pin-utils / zvariant / zvariant_derive / zbus_names）
  → exit code 0
```

此前是 7 条：`serial`（`RUSTSEC-2017-0008`）已随 `portable-pty` 0.9 清除。
剩下 6 条全部**阻塞在上游**，逐条结论见下：

| 告警 | 引入方 | 能否本仓消除 |
|---|---|---|
| `ttf-parser` | `y901-render` 自研字形引擎（直接依赖） | 否 —— 换成 FreeType 会破"零 C 依赖"承诺 |
| `rustybuzz` | `y901-render` 的 `shaping` feature | 否 —— 纯 Rust shaping 没有等价替代 |
| `pin-utils` | `rustbus → nix 0.26` | 否 —— `rustbus` 最新版仍是 0.19.3，其 nix 约束上不去 |
| `zvariant` / `zvariant_derive` / `zbus_names` | `accesskit_unix → zbus` | 否 —— 由 AccessKit 的 Linux 后端决定 |

`cargo audit` 未安装时不能把审计当作通过；发布前必须显式安装并运行 ——
"没审计"不等于"审计通过"。该快照只记录当天的 `cargo audit` 输出；当前门禁以
`cargo deny` + `deny.toml` 为准，详见 [SECURITY.md](../SECURITY.md)。

## `miniz_oxide` 双版本（`0.8.9` + `0.9.1`）

`cargo tree --workspace --duplicates` 显示两个版本同时存在：

```
miniz_oxide v0.8.9 <- png v0.18.1 <- y901-shell / y901-widgets
miniz_oxide v0.9.1 <- flate2 v1.1.10 <- png v0.18.1 (*)
```

**原因**：`png` 同时对 `miniz_oxide`（直接）与 `flate2`（间接）各有约束，两条路径选中了不同大版本。

**升级到 png 0.18.1 没有改变这一点**（2026-11-22 实测，仍是 0.8.9 + 0.9.1）。所以：

- **不属于我们能单独统一的依赖**：要统一需等 `png` 或 `flate2` 调整约束；
- **当前决策**：接受（只增二进制体积与编译时间，无行为差异）；
- 换回 `png 0.17` 也不解决问题，只把版本号写回旧的 —— 所以保留 0.18。

## `serial 0.4.0` —— **已清除**（2026-11-22，`portable-pty` 升到 0.9.0）

之前记为“lock 残留（不可达）”，**那个判断是错的**；后来更正为“`portable-pty` 0.8 的必选依赖”，
并留了三条出路。本轮走了第 1 条：

```
$ cargo update -p portable-pty
    Updating portable-pty v0.8.1 -> v0.9.0
    Removing serial v0.4.0 / serial-core / serial-unix / serial-windows
      Adding serial2 v0.2.39
    Removing ioctl-rs v0.1.6 / termios v0.2.2 / memoffset v0.6.5
    Updating nix v0.25.1 -> v0.28.0
```

**结论**：`RUSTSEC-2017-0008` 已从审计输出里消失（`cargo audit` 的 allowed warning 从 7 条降到 6 条）。
`portable-pty` 0.9 的 API 与本仓库用量兼容（只用 `native_pty_system` / `openpty` /
`spawn_command` / `take_writer` / `try_clone_reader` / `resize`），
当时 `y901-extras` 的 33 条单测与既有 8 条集成测试全绿，Windows 与 Linux
双平台验证通过；该矩阵随 `v0.14.0` 归档。

## `pin-utils 0.1.1` —— unmaintained

**状态**：`RUSTSEC-2026-0441`（2026-10-01，上游仓库归档后发布 0.1.1）。**不是漏洞**：
`cargo audit` / `cargo deny check` 只报维护性警告，没有安全公告。

**为什么在依赖图里**：`portable-pty` 升到 0.9 后只剩**一条**路径 ——

```
pin-utils v0.1.1
└── nix v0.26.4 <- rustbus v0.19.3    <- y901-backend-x11
```

**攻击面**：`pin-utils` 只提供 `pin_mut!` / `unsafe_pinned!` 等宏，是纯宏 crate，
不存在运行时解析或网络输入路径；我们**没有**直接调用它的宏（用 `core::pin::pin!` 即可替代）。

**重新评估的条件**：

1. `nix` 或 `rustbus` 升级到不再依赖 `pin-utils` 的版本（升级时顺手删 `deny.toml` 的 ignore）；
2. `pin-utils` 出现实际 CVE（不只是 unmaintained）；
3. 我们开始直接使用 `pin_utils` 的宏。

**当前结论：接受**（与 `serial` / `ttf-parser` 同口径），在 `deny.toml` 里显式 ignore 并在本节留痕。
