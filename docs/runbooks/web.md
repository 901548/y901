# Web / wasm32 构建与运行

## 环境

```bash
rustup target add wasm32-unknown-unknown
```

构建脚本使用与 workspace `Cargo.lock` 精确版本匹配的 `wasm-bindgen` CLI
（当前为 `0.2.129`），不依赖 `wasm-pack`。可用以下方式提供 CLI：

```powershell
cargo install --locked wasm-bindgen-cli --version 0.2.129
```

也可以把匹配版本的可执行文件路径显式传给 `WASM_BINDGEN` 环境变量；版本不一致时
脚本会硬失败。

## 构建

默认发布包：

```powershell
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release
```

常用变体：

```powershell
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release -A11y
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release -Shaping
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release -WebGl
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release -A11y -Shaping -WebGl
```

实验性可编辑 ARIA 镜像（不进入发布预算矩阵）：

```powershell
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release -EditableMirror
```

本地开发可使用默认 `-Profile dev`；它只报告大小并打印 `SKIP_RELEASE_BUDGET`，
不能作为发布证据。`-DevTools` 仅用于本地调试/测试，不能与 `-Profile release`
组合（脚本会直接失败）。需要在其他磁盘构建时显式设置：

```powershell
$env:CARGO_TARGET_DIR = "<独立 target 目录>"
```

构建产物位于 `www/pkg`、`www/pkg-a11y`、`www/pkg-shaping`、`www/pkg-webgl`
以及实验性 `www/pkg-a11y-editable`，均已列入 `.gitignore`，不入库。

### Release 体积门禁

`-Profile release` 会验证入口导出并按硬预算检查 wasm 体积；超限即失败：

| Bundle | 硬预算 |
|---|---:|
| `www/pkg` | 1.5 MiB |
| `www/pkg-a11y` | 1.75 MiB |
| `www/pkg-shaping` | 2.25 MiB |
| `www/pkg-webgl` | 1.5 MiB |

预算由 rustc 1.92、`opt-level=z`、去除 `name`/`producers` 段后测得，保留约
20–30% 回归余量；实测基线见 [PERFORMANCE.md](../PERFORMANCE.md)。

## 运行

```bash
python -m http.server 8000 --directory www
```

入口：

- `http://127.0.0.1:8000/`：基础示例（`www/index.html`）。
- `http://127.0.0.1:8000/debug.html`：开发者诊断页，需要 `-DevTools` 构建。
- `http://127.0.0.1:8000/a11y-form.html`：隐藏 ARIA 镜像示例，需要 `-A11y` 或
  含 `web-editable-mirror` 的构建。

## 验证边界

- CI 覆盖 wasm32 workspace 编译、feature 组合编译、feature graph 和 release bundle
  体积/导出门禁。
- 当前仓库没有自动浏览器 smoke 或真实读屏器验收脚本；这些项目为
  **NOT VERIFIED**，不能用编译成功替代。
- Web 后端仍是 T3 演示与触达层级，不作为生产环境承诺。功能细节与限制见
  [WASM.md](../WASM.md) 与 [PLATFORMS.md](../PLATFORMS.md)。
