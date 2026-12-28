# 依赖决策记录

> 只记录**需要解释**的依赖。普通依赖见各 `Cargo.toml`。
> 审计方式：CI 使用 `cargo deny --locked --all-features check`（由 `deny.toml` 汇总
> advisories、licenses、bans 与 sources）；有网络时辅以 `cargo audit`。两者
> 都不只是“没有告警”：`deny.toml` 对已知的 3 条维护性公告逐条记录 ignore
> 理由与重新评估条件。
>
> **2026-12-27 依赖安全恢复**：在线刷新 RustSec 数据库曾检出
> `RUSTSEC-2026-0724`（`zbus 5.19.0`，修复版本仅 `>= 6.9.0`）。现已通过
> Cargo 包别名改用 API 兼容、基于 `zbus 6.9.0` 的固定端口
> `nexaccess-unix 0.3.11`；旧 `zbus 5.19.0` 与 `zvariant` / `zbus_names` /
> `zvariant_derive` 已从锁文件清除，同时移除 `RUSTSEC-2026-0370` / `-0371` /
> `-0372` 三条旧 ignore。当前 `cargo deny` / `cargo audit` 均通过，剩余 3 条
> 维护性 ignore；替代依赖的供应链边界见下文。
>
> **2026-12-10 锁文件卫生**：根锁文件与 Workbench 锁文件已把已 yank 的
> `serde 1.0.229` / `serde_core` / `serde_derive` 升到 `1.0.230`，
> `pin-project-lite 0.2.17` 升到 `0.2.19`（均为兼容补丁升级）。
> `deny.toml` 中已不存在的 `RUSTSEC-2017-0008` 豁免已删除；
> `cargo deny --offline check` 输出 `advisories ok, bans ok, licenses ok,
> sources ok`。在线 advisory DB 刷新仍受 GitHub 网络影响，发布前需重跑在线检查。

## `fontdb 0.24.0` —— Linux 系统字体发现（`y901-backend-x11` / `y901-backend-wayland`）

**状态**：纯 Rust，MIT/Apache-2.0 兼容，当前在允许许可证集合内；不是 C/C++
依赖。仅作为 `x86_64-unknown-linux-gnu` 目标的 `y901-backend-x11` 传递依赖
与 `target_os = "linux"` 的 `y901-backend-wayland` 直接依赖出现，默认构建的
Windows/WASM 依赖图不包含它。

**为什么引入**：P2.3 Linux FontLocator 需要枚举字形目录、解析 face collection
与读取字体元数据。`fontdb` 使用 `ttf-parser` 而不是 FreeType/Fontconfig，并且
在 manifest 中关闭默认 feature、只启用 `std` 与 `fs`，避免额外系统探测或
`memmap` 路径。它还引入纯 Rust 的 `slotmap` 与 `tinyvec` 传递依赖。

**当前边界**：`LinuxFontLocator` 是 `y901-backend-x11` 的私有模块，
`WaylandFontLocator` 是 `y901-backend-wayland` 的私有模块；两者都已接入各自
生产软后端的启动扫描、DPI 变化与弹层/系统字体新鲜度缓存路径，只构建请求字族
与 `FontPolicy` 回退字族的 catalog；目录构建失败时回退旧的
`resolve_font_path` / `platform_fallback_paths` 路径。X11 系统字体热刷新与运行期
`set_font` 已接线；真实 Linux 桌面运行时验收、Wayland 非 Latin 布局与跨平台
fallback 验收仍未完成（**NOT VERIFIED**）。

**重新评估条件**：升级 Rust MSRV、引入默认 feature（尤其是 fontconfig/C 绑定）、
需要支持不可信远程字体文件，或 `fontdb` 出现实际安全公告时重新审计。

## `ttf-parser 0.25.1` —— unmaintained

**状态**：`RUSTSEC-2026-0192`，作者不再维护。**不是漏洞**（`cargo audit` 退出码 0）。

**为什么钉死这个版本**：

- `y901-render` 的自研字形引擎用它解析 TTF 轮廓（`crates/y901-render/src/font_engine/`）；
  这是"零 C 依赖"承诺的关键一环 —— 换成 FreeType 就破了承诺。
- **攻击面**包括本机字体文件（平台 locator 发现的系统字体、`Options.font`）以及调用方
  显式传入的字节：`FontResourceSnapshot::from_bytes`、`FaceSlot::from_bytes` 与 Web
  `ExplicitFontRegistry` 都直接进入解析器。Y901 自身不会联网下载字体，也没有接入远程
  字体预览或 SFTP 字体上传；显式 bytes 调用方必须把输入视为**不可信数据**并自行限制
  大小、来源与滥用预算。

**重新评估的条件**（任一条成立就该重新评估，而不是继续"接受风险"）：

1. 接入**远程字体预览**（从网络拉字体字节）；
2. 接入**SFTP 字体上传**（用户上传任意字体文件）；
3. `ttf-parser` 出现**实际 CVE**（不只是 unmaintained）；
4. 要求在框架内对任意不可信字体字节提供强隔离解析沙箱（例如插件市场字体包）。

**退路（B 方案，按成本递增）**：

1. `cargo vendor` 把 `ttf-parser 0.25.1` 源码收进仓库，锁定版本并**自己维护**；
2. 在 vendored 源码上打补丁：轮廓点数上限、嵌套深度限制、单字形解析超时
   （恶意字体最常利用的是"点数爆炸"导致的 CPU/内存耗尽，而不是内存越界）；
3. 迁移到另一个纯 Rust 解析器（工作量约 1–2 天，需要重跑全部字形像素测试）。

**当前结论：当前版本选 A（接受风险）**，显式 bytes API 由调用方承担输入可信边界；
若要在框架内承诺解析任意不可信字体，必须先执行 B 方案（vendored 加固或替换解析器）。

## `serial 0.4.0` —— **已清除**（历史记录）

**历史状态**：`RUSTSEC-2017-0008`，2017 年起无人维护。早期记录曾误判它是
`Cargo.lock` 中的不可达残留；后续核实它是 `portable-pty 0.8` 的必选依赖。

**处理结果**：`portable-pty` 从 `0.8.1` 升到 `0.9.0` 后，`serial` / `serial-core` /
`serial-unix` / `serial-windows`、`termios`、`ioctl-rs` 与 `memoffset 0.6.5` 全部移出，
改由 `serial2 0.2.39` 提供串口支持；`nix` 从 `0.25.1` 升到 `0.28.0`。

**当前状态**：当前 `Cargo.lock` 不含旧 `serial*` crate，只含维护中的
`serial2 0.2.39`；`RUSTSEC-2017-0008` 已从 `cargo audit` 输出消失，allowed warning
从 7 条降到 6 条。`portable-pty 0.9` 的 API 与本仓库用量兼容，当时 `y901-extras`
33 条单测与 8 条集成测试在 Windows/Linux 均通过。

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
3. 我们新增远程字体下载，或要求框架承担不可信字体字节的解析承诺。

**当前结论：接受**（与 `ttf-parser` / `pin-utils` 同口径），
在 `deny.toml` 里显式 ignore 并在本节留痕。

## `zvariant` / `zbus_names` / `zvariant_derive` —— **已清除**（历史记录）

**历史状态**：`RUSTSEC-2026-0370` / `-0371` / `-0372`（均 2026-10-16，
上游停止维护）；当时只是维护性警告，只在启用 `unix-atspi` 的 Linux 构建中出现。

**处理结果**：`zbus` 升级到 `6.9.0` 后不再依赖这三个归档 crate，改由其
`zbus_macros` / `zbus_utils`、`zcheapstr`、`zocket`、`zruntime` 等纯 Rust
组件承担；`Cargo.lock` 已不含旧 `zvariant 5`、`zvariant_derive 5` 与
`zbus_names 4`。三条 advisory 从锁文件消失，`deny.toml` 与两处 workflow
的对应 ignore 一并移除。

**当前状态**：依赖迁移已完成，无需继续接受这三个 crate 的维护性风险。

## `zbus 5.19.0` —— RUSTSEC-2026-0724 **已解除**（历史记录）

**历史状态**：真实安全漏洞（2026-12-26，`RUSTSEC-2026-0724` /
`GHSA-pw6x-mf6v-82h4`，CVSS 5.5，DoS）。受影响版本收到携带未知 header field
的 D-Bus 消息后停止读取连接；规范要求忽略未知字段，因此任何能向同一连接发送
消息的本地对端都能让服务端不再响应。**修复版本为 `zbus >= 6.9.0`**，没有
5.x 修补版本。

**当时为什么不能直接升级**：最新官方 `accesskit_unix 0.24.2` 与 `atspi 0.30.0`
仍声明 `zbus ^5.19` / `^5.5`，无法解析到 `zbus 6.9.0`；强升 `zbus 6` 会破坏
公开 API。当时可行路线只有 vendored 5.x 回补、自行重写 AT-SPI 桥，或采用
已迁移到 `zbus 6` 的 API 兼容端口。

**当前处理（固定版本端口）**：`crates/y901-a11y/Cargo.toml` 通过 Cargo 包别名
保持源码导入路径 `accesskit_unix` 不变：

```toml
accesskit_unix = { package = "nexaccess-unix", version = "=0.3.11", optional = true }
```

实际依赖为 crates.io 上的 `nexaccess-unix 0.3.11` 及其 AT-SPI 协议栈
`nexaccess-atspi 0.5.3` / `nexaccess-atspi-adapter 0.6.2` /
`nexaccess-atspi-common 0.4.2` / `nexaccess-atspi-proxies 0.5.1`，底层使用
`zbus 6.9.0`；`accesskit_consumer` 同时更新到 `0.39.3`。该路径只在 Linux 且
启用 `unix-atspi` 时编译，默认/Windows/WASM 依赖图不包含它。

**已执行的验证与审查**：

- `cargo deny --locked --all-features check` 四类检查通过；在线
  `cargo audit` 扫描 172 个依赖、1695 条公告，0 vulnerability。
- 对照官方 API 审查确认 `Adapter::new`、`update_if_active`、
  `set_root_window_bounds`、`update_window_focus_state` 与 Drop 生命周期可兼容；
  该端口无 `unsafe` 初始化逻辑、无 `build.rs`、无进程执行或遥测写入，许可证
  通过 `cargo deny` 检查。
- WSL Ubuntu 22.04 私有 D-Bus 的真实 AT-SPI 冒烟通过：树、按钮/复选框动作、
  文本编辑、滑块值与密码脱敏；X11 `a11y,shaping` 单测与 workspace
  `--all-features --lib` 通过。Orca 真人读屏器、真实 GNOME/KDE 会话仍未验收。

**剩余供应链边界与回切条件**：

1. `nexaccess-unix` 是第三方社区维护端口而非 AccessKit 官方发布；必须保持精确
   版本 `=0.3.11`，禁止无审计地跟随更新。
2. 端口相对旧适配器增加了更多 AT-SPI action/interface，Drop 时会注销全部节点
   接口；自动化冒烟覆盖了当前主路径，但真实桌面读屏器行为仍需后续验收。
3. 官方 `accesskit_unix` / `atspi` 支持 `zbus >= 6.9` 后，优先切回官方实现并重跑
   `cargo deny`、`cargo audit`、WSL X11/AT-SPI 测试与真实桌面验收。
4. 若 `nexaccess-*` 出现安全公告、来源变化或维护停滞，立即重新审计，不得以
   “当前门禁通过”替代供应链复核。

## 审计基线

### 当前门禁（2026-12-27，在线 RustSec 刷新）

```text
cargo deny --locked --all-features check
  → advisories ok, bans ok, licenses ok, sources ok
  → exit code 0

cargo audit --file Cargo.lock \
  --ignore RUSTSEC-2026-0192 \
  --ignore RUSTSEC-2026-0206 \
  --ignore RUSTSEC-2026-0441 \
  -D warnings
  → fetched advisory database from RustSec
  → loaded 1695 security advisories
  → scanning 172 crate dependencies
  → 0 vulnerabilities, exit code 0
```

`deny.toml` 的 `[graph] all-features = true` 强制把 `shaping`、`unix-atspi`、
`windows-uia` 等可选依赖也纳入检查；现有 3 条 ignore 与 §`ttf-parser`/
`rustybuzz`/`pin-utils` 的维护性公告一一对应。`RUSTSEC-2026-0724` 与三条
`zvariant` 家族公告均已不在依赖树中，也没有被 ignore。主机环境未实际执行托管
CI；本地 `cargo deny` / `cargo audit` 通过不等于 GitHub runner 已复核。

### 历史快照（2026-11-22，`cargo audit`）

```
cargo audit            # 2026-11-22，portable-pty 升到 0.9.0 之后
  → 0 vulnerabilities
  → 6 allowed warnings（ttf-parser / rustybuzz / pin-utils / zvariant / zvariant_derive / zbus_names）
  → exit code 0
```

此前是 7 条：`serial`（`RUSTSEC-2017-0008`）已随 `portable-pty` 0.9 清除。
当时剩余 6 条的结论见下（其中 `zvariant` / `zbus_names` / `zvariant_derive`
与 `zbus 5.19` 已于 2026-12-27 随固定 `zbus 6.9` 端口移除；当前仅保留前 3 条
维护性 ignore）：

| 告警 | 引入方 | 能否本仓消除 |
|---|---|---|
| `ttf-parser` | `y901-render` 自研字形引擎（直接依赖） | 否 —— 换成 FreeType 会破"零 C 依赖"承诺 |
| `rustybuzz` | `y901-render` 的 `shaping` feature | 否 —— 纯 Rust shaping 没有等价替代 |
| `pin-utils` | `rustbus → nix 0.26` | 否 —— `rustbus` 最新版仍是 0.19.3，其 nix 约束上不去 |
| `zvariant` / `zvariant_derive` / `zbus_names` | `accesskit_unix → zbus` | 已清除 —— `zbus 6.9` 不再依赖这三个归档 crate |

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

## `serial` 清除记录（2026-11-22，`portable-pty` 升到 0.9.0）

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

**当前结论：接受**（与 `ttf-parser` 同口径），在 `deny.toml` 里显式 ignore 并在本节留痕。
