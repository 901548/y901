# Y901 app template

这是一个最小、纯粹的 Rust Y901 应用模板，同一份 UI 同时用于 Windows、Linux/X11
和 Web。模板使用 `y901::app` 声明式应用层：`TemplateApp` 保存业务状态，`Msg`
表示交互，`view()` 根据状态描述界面；消息默认触发 view 重建。

模板是一个**独立 Cargo workspace**，不是框架 workspace member；因此它不会被根目录
的 `cargo test --workspace` 重复构建。

## 目录

| 文件 | 作用 |
|---|---|
| `src/lib.rs` | `TemplateApp`、`Msg`、`update` / `view`；Web 的 `start()` 入口 |
| `src/main.rs` | Windows / X11 原生进程入口 |
| `web/index.html` | 浏览器 canvas、wasm 初始化和 `start()` 调用 |
| `Cargo.toml` | 指向本仓库 crate 的 path 依赖 |
| `Cargo.lock` | 应用锁文件；复制模板后按新的依赖版本运行 `cargo update` |
| `LICENSE*` | 与框架一致的 `MIT OR Apache-2.0` 双许可文本 |

模板包含一个真实页面：名称输入框、备注 `text_area`、大小写复选框、
“Say hello” / “Clear” / “Quit”按钮、状态标签，以及粘底滚动的活动日志。
日志最多保留最近 8 行。Windows/X11 的 Quit 会退出进程；Web 的 Quit 会停止当前
浏览器 runtime，最终退出页面由关闭标签页/窗口完成。

## 状态与消息在哪里改

- 业务状态集中在 `src/lib.rs` 的 `TemplateApp`：`name`、`notes`、`clicks`、
  `uppercase`、`greeting` 和 `logs`。
- 控件交互先产生 `Msg`，由 `update` 修改状态，再由 `view` 生成新界面。
- `text_input` 的变更映射到 `Msg::Name`；`text_area` 的变更映射到
  `Msg::Notes(String)`；复选框映射到 `Msg::Uppercase`。
- “Say hello”追加一条日志并更新状态文本；“Clear”清空输入、复选框、日志、
  点击计数和状态文本。

`y901::app` v1 会在消息处理后重建整棵树，没有细粒度 diff；弹层、异步唤醒和
多窗口等场景仍有缺口。完整语义、受控输入状态迁移和限制见
[`docs/APP_LAYER.md`](../../docs/APP_LAYER.md)。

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

在模板目录中检查原生目标：

```bash
cd templates/y901-app
cargo check --locked
```

检查 Web 目标：

```bash
rustup target add wasm32-unknown-unknown
cargo check --locked --target wasm32-unknown-unknown
```

模板使用自己的 `Cargo.lock` 和 `--locked`。框架依赖升级后，在模板目录运行
`cargo update`，再把更新后的锁文件与模板一起提交。`web/pkg/` 是 wasm-pack 生成物，
已在模板 `.gitignore` 中排除。

## 改用 crates.io 版本

当前模板仍依赖仓库内的本地 path，这不表示 `y901` 或模板已经发布到 crates.io。
模板默认依赖如下：

```toml
y901 = { path = "../../crates/y901", version = "0.14.0" }
```

只有确认目标版本已经发布后，才把这一行换成对应的 crates.io 版本：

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
