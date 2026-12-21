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
