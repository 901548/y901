# Web / wasm32 构建与运行

## 环境

```bash
rustup target add wasm32-unknown-unknown
cargo install wasm-pack
```

## 构建

默认演示包：

```powershell
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release
```

无障碍示例包：

```powershell
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release -A11y
```

构建产物位于 `www/pkg` 和 `www/pkg-a11y`，均不入库。

## 运行

```bash
python -m http.server 8000 --directory www
```

入口：

- `http://127.0.0.1:8000/`：基础示例。
- `http://127.0.0.1:8000/debug.html`：开发者诊断页。
- `http://127.0.0.1:8000/a11y-form.html`：隐藏 ARIA 镜像示例。

Web 后端仍是 T3 演示层级，不作为生产环境承诺。
