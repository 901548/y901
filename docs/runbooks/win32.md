# Windows / Win32 构建与运行

## 环境

- Windows 10 或更高版本。
- Rust `1.92`（由 `rust-toolchain.toml` 固定）。
- 可选：支持 D3D11 的 GPU；没有 GPU 时框架可走软件渲染路径。

## 命令

```powershell
cargo check --workspace --all-targets
cargo run -p y901 --example hello
```

应用模板：

```powershell
cargo run --manifest-path templates/y901-app/Cargo.toml
```

## 说明

- `y901` 是单一入口，平台选择在 facade 内部完成。
- 业务代码不需要写 `#[cfg(target_os = "windows")]`。
- 零 C 依赖守卫：

```powershell
cargo test -p y901-shell --test no_c_deps
```

调试探针说明见 `docs/runbooks/win32-debug.md`。

## Windows UIA 自动化验收

`scripts/uia-smoke.ps1` 构建 `crates/y901/examples/a11y_smoke.rs`，以
`Y901_FORCE_SOFT=1` 启动真实窗口，并用 Windows UI Automation
(`System.Windows.Automation`) 客户端检查：

- 按 PID 与标题找到窗口；
- 按钮 `InvokePattern` 触发点击并把状态文本更新为 `Clicks: 1`；
- 复选框 `TogglePattern` 从 Off 切到 On；
- 文本框 `ValuePattern` 从 `hello` 改为 `world`；
- 密码节点 `IsPassword=true`，且口令原文不出现在 UIA 树中；
- 滑块 `RangeValuePattern` 从 0.4 改为 0.7。

```powershell
pwsh -NoProfile -File scripts/uia-smoke.ps1 -TargetDir <独立 target 目录>
```

省略 `-TargetDir` 时使用 `CARGO_TARGET_DIR`，否则使用仓库内 `target/`。该脚本
需要交互式 Windows 桌面，不是无头 CI 项。它验证真实 HWND 的 UIA 树与动作回派，
但 **不替代 Narrator 人工朗读、焦点顺序和完整控件矩阵验收**（**NOT VERIFIED**）。

## 原生文件对话框手工验收

`y901::file_dialog` 的自动化测试只创建并配置 Common Item Dialog，不弹出窗口。
发布前若需要平台运行验收，应在交互式 Windows 桌面手工检查：

- 从应用按钮打开对话框，确认 owner 主窗口不会在对话框后面失去层级；
- 打开文件、保存文件、选择目录三种模式都能显示并取消；
- 过滤器名称与 `*.ext` 模式正确显示；
- 打开多选返回多个路径，保存模式的覆盖确认生效；
- 取消返回 `Ok(None)`，非法参数返回 `InvalidRequest`；
- Linux/X11 与 Web 构建调用时返回 `Unsupported`，不 panic。

这些真实交互项在 CI 中为 **NOT VERIFIED**；单元测试不能替代手工结果。

## 原生系统通知手工验收

`y901::notification` 的自动化测试只验证 WinRT 激活、Toast 对象创建、XML 转义
与参数校验，不调用 `Show`。发布前若需要平台运行验收，应在交互式 Windows 桌面
手工检查：

- 为测试应用注册 AUMID（开始菜单快捷方式或
  `HKCU\Software\Classes\AppUserModelId\<AUMID>`），并通过 `Notification::app_id`
  传入；
- 标题与正文按预期出现在通知中心，XML 特殊字符（`&`、`<`、`>`、引号）不被截断；
- 不提供 `app_id` 的未打包应用返回结构化 `Platform` 错误而不是 panic；
- 系统通知被禁用时仍能返回错误或按系统策略处理，不崩溃；
- Linux/X11 与 Web 构建调用时返回 `Unsupported`，不 panic。

这些真实显示项在 CI 中为 **NOT VERIFIED**；单元测试不能替代手工结果。
