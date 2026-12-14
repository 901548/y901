# Y901 v0.14.0

发布日期：2026-12-14。

## 发布内容

- 12 个 workspace crate 统一发布为 `0.14.0`。
- 纯 Rust 文本管线继续以 `CellGridEngine` 保持等宽兼容，并提供可选的
  `ProportionalEngine` shaping 路径。
- Win32/D3D11、X11/EGL-GLES3 和 Web/WebGL2 共用同一渲染场景与控件语义。
- 原生 `desktop-debug` / `devtools` 探针和 Web 诊断页可用。
- Web 隐藏 ARIA 镜像、表单语义、IME 焦点代理和开发者诊断入口可用。
- 模板、crates.io 打包、README 元数据和发布脚本保持同步。

## 发布验证

本次发布完成了：

- 12/12 crate 上传与 crates.io 可见性检查。
- docs.rs 12/12 构建。
- 独立消费者项目编译与启动验证。
- GitHub Release、发布 tag 和 CI 记录。

完整的测试日志、设备证据和逐项验收记录保存在 Git 标签 `v0.14.0`；`main`
分支在发布后做了仓库收口，不再携带测试产物。

## 兼容性

- MSRV：Rust `1.92`。
- 平台：Windows 为 T1，Linux/X11 为 T2，Web 为 T3。
- `y901` 默认不依赖终端扩展；`terminal` / `extras` feature 仍需显式开启。
- 破坏性 API 变更按 0.x 规则提升 minor 版本。

## 后续

0.14.0 是当前正式发布版本。后续是否继续开发由新的计划重新定义，不复用本次收口
前的临时计划文件。

相关文档：

- `MIGRATION_0.13.md`
- `MIGRATION_0.14.md`
- `STATUS.md`
- `CRATES_IO.md`
