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
| `www/pkg` | 1.75 MiB |
| `www/pkg-a11y` | 2.1 MiB |
| `www/pkg-shaping` | 2.5 MiB |
| `www/pkg-webgl` | 1.9 MiB |

预算由 rustc 1.92、`opt-level=z`、`LTO=fat`、`codegen-units=1`、去除
`name`/`producers` 段后测得，保留约 15–20% 回归余量；实测基线见
[PERFORMANCE.md](../PERFORMANCE.md)。

## 运行

```bash
python -m http.server 8000 --directory www
```

`www/debug.html` 会请求 `/fonts/default.ttf`。该文件被 `.gitignore` 排除，
手工运行前可从仓库固定 fixture 复制一份本地忽略副本（不要提交）：

```powershell
New-Item -ItemType Directory -Force www/fonts | Out-Null
Copy-Item crates/y901-render/testdata/fonts/DejaVuSans.ttf www/fonts/default.ttf
```

`scripts/web-smoke.mjs` 会自动把同一 fixture 映射到 `/fonts/default.ttf`，无需
手工复制。

入口：

- `http://127.0.0.1:8000/`：基础示例（`www/index.html`）。
- `http://127.0.0.1:8000/debug.html`：开发者诊断页，需要 `-DevTools` 构建。
- `http://127.0.0.1:8000/a11y-form.html`：隐藏 ARIA 镜像示例，需要 `-A11y` 或
  含 `web-editable-mirror` 的构建。

## 无头浏览器冒烟

在装有 Chrome/Chromium 与 Node.js 的开发机上，可对 dev/`-DevTools` bundle
执行真实浏览器冒烟：

```powershell
pwsh -NoProfile -File scripts/web-build.ps1 -Profile dev -DevTools
node scripts/web-smoke.mjs

# WebGL2 路径（无头 Chrome 内使用 SwiftShader 软件 GL）
pwsh -NoProfile -File scripts/web-build.ps1 -Profile dev -DevTools -WebGl
node scripts/web-smoke.mjs --pkg-dir www/pkg-webgl --expect-backend webgl2
```

脚本启动本地 HTTP 服务（`application/wasm`），加载 `www/debug.html`，注入
`crates/y901-render/testdata/fonts/DejaVuSans.ttf` 作为页面字体，断言：

- `Y901 debug ready` 标题与 `mount-state=mounted`；
- 预期 backend（`2d` 或 `webgl2`）、非零 canvas 尺寸、最近帧 `error=none`；
- debug 快照状态成功；
- HTML、JS、wasm 和字体均以 HTTP 200 提供；
- 截图写入 `target/web-smoke/debug-<backend>.png` 且不是空文件。

可选的隐藏 ARIA 镜像冒烟（需要 `-A11y` bundle）：

```powershell
pwsh -NoProfile -File scripts/web-build.ps1 -Profile dev -A11y
node scripts/web-smoke.mjs --page a11y-form
```

`--page a11y-form` 加载 `www/a11y-form.html` 与 `www/pkg-a11y`，断言：

- 页面到达 `Y901 a11y form ready`，canvas 尺寸非零；
- `#y901-a11y` 是隐藏的 `role="application"` 镜像，`#y901-live` 是
  `aria-live="assertive"` 的 `alert` 区域；
- 邮箱、电话、敏感密码三个 textbox 的角色、标签、`aria-required` /
  `aria-invalid` 状态；
- 电话的非敏感值可见；敏感密码的值与描述只显示固定占位，secret 不进入镜像；
- `form-summary` 的 table / columnheader / row / cell 身份、选中行与
  `aria-activedescendant` 指向的活动单元格。
- 同一页面通过 CDP `Accessibility.getFullAXTree` 暴露的 Chrome 无障碍树：
  application/alert/textbox/table/row/cell/columnheader 角色、required/invalid
  属性和活动单元格 idref，且 secret 不进入 AXTree。

该模式同时验证序列化 DOM 镜像与 Chrome AXTree；AXTree 是读屏器消费的浏览器
自动化表面，但仍不覆盖键盘/IME、真人读屏器或完整交互验收。加
`--dump-dom <path>` 可保存完整 DOM，加 `--dump-ax <path>` 可保存原始 AXTree
供对比。AXTree 模式需要 Node.js 22+（内置全局 `WebSocket`），不需要 npm 依赖。

可用 `--chrome` / `CHROME_PATH` 指定浏览器，`--pkg-dir` 选择
`www/pkg`/`www/pkg-webgl`，`--expect-backend` 指定 `2d`/`webgl2`，
`--page` 选择 `debug`/`a11y-form`，`--a11y-pkg-dir` 覆盖 a11y bundle 路径，
`--out-dir` 改变截图目录；无浏览器环境可加 `--allow-missing-chrome` 明确
记为 SKIP。WebGL2 冒烟使用 SwiftShader 软件 GL；真实硬件 GPU/驱动、上下文
丢失恢复、真实系统 IME、物理输入、跨浏览器或读屏器仍为 **NOT VERIFIED**。

### 浏览器交互冒烟（`--interaction`）

在上述 dev bundle 基础上加 `--interaction` 可运行 CDP 交互验收；相应 bundle
必须带 `-DevTools`：

```powershell
pwsh -NoProfile -File scripts/web-build.ps1 -Profile dev -DevTools
node scripts/web-smoke.mjs --interaction

pwsh -NoProfile -File scripts/web-build.ps1 -Profile dev -DevTools -WebGl
node scripts/web-smoke.mjs `
  --pkg-dir www/pkg-webgl --expect-backend webgl2 --interaction

pwsh -NoProfile -File scripts/web-build.ps1 -Profile dev -DevTools -A11y
node scripts/web-smoke.mjs --page a11y-form --interaction
```

交互模式覆盖：

- 鼠标点击命中、语义树焦点与隐藏输入代理焦点；`Tab`/`Shift+Tab`；真实文本
  插入；`Ctrl+C`/`Ctrl+V` 剪贴板往返；`Ctrl+S` 命令派发。
- `DPR=2` 视口变更后的 canvas backing store、renderer、tree viewport、`Resize` /
  `ScaleChanged` 计数与缩放后命中测试。
- 按下指针后的 window blur 指针取消（精确一次 `PointerCancel`、不伪造
  `MouseUp`、迟到 release 被忽略、focus 恢复代理）及 `visibilitychange`
  suspend/resume 生命周期。
- A11y 表单的邮箱输入在 TextInput 探针、隐藏 ARIA 镜像和 Chrome AXTree 中同步；
  敏感密码隐藏代理切换为 `type=password` 且 DOM/AXTree 持续脱敏；window paste
  桥接更新工作区剪贴板缓存。

未捕获异常、控制台 error 或 `[y901]` 警告会使交互冒烟失败。普通 `-A11y`
（不带 `-DevTools`）仍应先运行 `node scripts/web-smoke.mjs --page a11y-form`，
确认页面不会因静态导入 DevTools 专属探针而启动失败。

## 验证边界

- PR CI 覆盖 wasm32 workspace 编译、feature 组合编译、feature graph 和 release
  bundle 体积/导出门禁。
- 真实平台自动化冒烟（Windows UIA、Linux Xvfb AT-SPI、Web Canvas 2D/WebGL2/ARIA
  AXTree/交互）已接入 `.github/workflows/platform-smoke.yml`（每周定时 + 手动
  触发），本地也可直接运行上述脚本；该工作流尚未在 GitHub 托管 runner 上实际
  执行。真实硬件 GPU/驱动、上下文丢失恢复、真实系统 IME、物理输入、跨浏览器
  与真实读屏器仍为 **NOT VERIFIED**，不能用编译成功或 Chrome 自动化替代。
- Web 后端仍是 T3 演示与触达层级，不作为生产环境承诺。功能细节与限制见
  [WASM.md](../WASM.md) 与 [PLATFORMS.md](../PLATFORMS.md)。
