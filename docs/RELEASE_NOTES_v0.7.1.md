# Y901 v0.7.1 发布说明

> 版本：`0.7.1` · 上一版：[`RELEASE_NOTES_v0.7.0.md`](RELEASE_NOTES_v0.7.0.md)（2026-12-01 已发布）
>
> **状态：已于 2026-12-01 发布。** 这是纯文档与发布元数据补丁，没有 Rust API 变更。

## 修复

crates.io 会按 crate 包根目录重写 README 中的相对链接。仓库的 12 个 crate 共用根
`README.md`，但发布后中文说明链接 `README.zh-CN.md` 被重写成：

```text
https://github.com/901548/y901/blob/HEAD/crates/y901/README.zh-CN.md
```

该路径不存在，因此从 crates.io 跳转中文说明和其他文档时得到 404。

本版把 README 中所有指向仓库文件的链接改成明确的
`https://github.com/901548/y901/blob/main/...` 绝对地址，包括：

- 中文 README、Roadmap、平台支持、快速开始与发布说明；
- 无障碍验收、状态、架构、发布流程与 Web 设计文档；
- Security、Contributing 与双许可证文件。

同时把 README 的安装版本更新为 `0.7.1`，移除已过期的 “ready” 文案。

## 防回归

`scripts/gate.ps1` 新增检查：根 `README.md` / `README.zh-CN.md` 不允许出现仓库内相对
链接。原因是 crates.io 不会把这种链接重写到仓库根目录，而会落到
`crates/<crate>/` 下；该检查在本地门禁和 CI 中都会执行。

## 兼容性

- 没有 Rust 源码、公开 API、渲染或行为变更；
- 像素哈希与 wasm 体积不应变化；
- `cargo semver-checks` 预期为无破坏性变更。

## 验证

- `scripts/gate.ps1`；
- 12 个 crate 打包检查；
- `scripts/check-consumer.ps1 -Version 0.7.1`；
- 从 crates.io README API 核对中文说明链接已指向存在的 GitHub 路径。
