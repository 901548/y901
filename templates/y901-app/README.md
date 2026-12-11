# Y901 app template

这是一个最小、纯粹的 Rust Y901 应用模板，同一份 UI 同时用于 Windows、Linux/X11
和 Web。模板是一个**独立 Cargo workspace**，不是框架 workspace member；因此它不会
被根目录的 `cargo test --workspace` 重复构建。

## 目录

| 文件 | 作用 |
|---|---|
| `src/lib.rs` | 共享的 `Host`、页面和控件；Web 的 `start()` 入口 |
| `src/main.rs` | Windows / X11 原生进程入口 |
| `web/index.html` | 浏览器 canvas、wasm 初始化和 `start()` 调用 |
| `Cargo.toml` | 指向本仓库 crate 的 path 依赖 |
| `Cargo.lock` | 应用锁文件；复制模板后按新的依赖版本运行 `cargo update` |
| `LICENSE*` | 与框架一致的 `MIT OR Apache-2.0` 双许可文本 |

模板包含一个真实页面：文本输入框 + “Say hello”按钮 + 状态标签 + “Quit”按钮。
Windows/X11 的 Quit 会退出进程；Web 的 Quit 会停止当前浏览器 runtime，最终退出
页面由关闭标签页/窗口完成。

## 从本仓库运行

在仓库根目录执行：

```bash
cargo run --manifest-path templates/y901-app/Cargo.toml
```

也可以进入模板目录执行 `cargo run`。Linux 需要可连接的 X server；无桌面环境可用
`xvfb-run` 做 headless 冒烟：

```bash
xvfb-run -a -s "-screen 0 1280x800x24" \
  cargo run --manifest-path templates/y901-app/Cargo.toml
```

## Web

前提：Rust 的 `wasm32-unknown-unknown` target 和 `wasm-pack`。

```bash
cd templates/y901-app
rustup target add wasm32-unknown-unknown
wasm-pack build --target web --out-dir web/pkg
python3 -m http.server 8000 --directory web
```

打开 `http://127.0.0.1:8000/`。Windows 上可用
`python -m http.server 8000 --directory web`。`web/pkg/` 是生成物，不应提交。
需要框架调试导出时，可显式启用模板的 `devtools` feature：

```bash
wasm-pack build --target web --out-dir web/pkg -- --features devtools
```

生产构建不要开启该 feature。

## 检查

从仓库根目录：

```powershell
pwsh -NoProfile -File scripts/check-template.ps1
```

Linux/WSL：

```bash
bash scripts/check-template.sh
```

检查脚本会先验证模板自己是 workspace root，再执行当前宿主 `cargo check`，最后
验证 `wasm32-unknown-unknown`。完整检查必须同时通过 native 与 wasm 两步，退出码
为 0；在 Windows、Linux/WSL 上分别运行即可覆盖三端编译路径。需要安装依赖时可给
PowerShell 脚本加 `-Online`，或给 shell 脚本设置 `ONLINE=1`。

只跑宿主检查时可以用 `-SkipWasm`（PowerShell）或 `SKIP_WASM=1`（shell）加快本地
循环，但它不是完整验证：脚本会打印 `TEMPLATE NOT FULLY VERIFIED` 并以退出码 2
结束。不要把退出码 2 当作发布证据；Web 侧必须运行不带跳过参数的完整检查。

脚本使用模板自己的 `Cargo.lock` 和 `--locked` 复现依赖；CI 还传入 `-SelfTest`
（shell 为 `SELF_TEST=1`），用临时副本验证破坏 manifest 或移除 lock 时检查会失败，
避免“脚本永远绿”；自测也拒绝把“仅宿主跳过状态”误判成负向用例通过。`web/pkg/`
是 wasm-pack 生成物，已在模板 `.gitignore` 中排除。
模板是独立 workspace，这个 lock 不会自动跟随根 workspace 的 `Cargo.lock`；框架
依赖升级后，在模板目录运行 `cargo update` 并提交更新后的锁文件，CI 的 `--locked`
会在忘记更新时失败而不是静默漂移。

## 发布后改为 crates.io 版本

模板默认使用仓库内 path 依赖：

```toml
y901 = { path = "../../crates/y901", version = "0.14.0" }
```

复制到独立项目或发布后，把这一行换成当前 crates.io 版本：

```toml
y901 = "0.14.0"
```

`wasm-bindgen` 只用于 wasm 入口，继续保留在目标条件依赖中：

```toml
[target.'cfg(target_arch = "wasm32")'.dependencies]
wasm-bindgen = "0.2"
```

替换依赖后运行一次 `cargo update`，让模板自己的 `Cargo.lock` 与新的依赖来源一致。

如果要把模板加入你自己的 workspace，按你的 workspace 规则调整或删除模板中的
`[workspace]` 表。

模板已包含 `LICENSE`、`LICENSE-MIT` 和 `LICENSE-APACHE`，沿用本仓库的
`MIT OR Apache-2.0` 双许可。复制成独立应用时，请保留这些文件，或按你的项目实际
分发方式替换为新的许可证；wasm-pack 的打包警告应不再出现。第三方依赖的许可证仍
以其各自 crate 为准。

平台 runbook：

- [Windows](../../docs/runbooks/win32.md)
- [Linux/X11](../../docs/runbooks/x11.md)
- [Web](../../docs/runbooks/web.md)
