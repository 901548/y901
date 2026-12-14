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
