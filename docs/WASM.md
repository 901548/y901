# Web / wasm32 后端

Y901 的 Web 后端面向 `wasm32-unknown-unknown`，与桌面后端共用布局、控件、语义树、
渲染场景和文本管线。

## Feature 转发

Workspace 默认 feature 保持为空；Web 能力通过 facade 显式开启并由 shell 转发到
wasm32 后端：

| Facade feature | 转发链 | 作用 |
|---|---|---|
| `a11y` | `y901/a11y` → `y901-shell/a11y` → `y901-backend-web/a11y` | 隐藏 ARIA 镜像 |
| `shaping` | `y901/shaping` → `y901-shell/shaping` → `y901-backend-web/shaping` | 复杂文本 shaping 与私有 fallback resolver |
| `webgl` | `y901/webgl` → `y901-shell/webgl` → `y901-backend-web/webgl` | WebGL2 实例化上屏；无上下文时回退 Canvas 2D |
| `web-editable-mirror` | `y901/web-editable-mirror` → shell → web；隐含 `a11y` | 实验性可编辑 ARIA 镜像 |
| `devtools` | `y901/devtools` → `y901-shell/devtools` → shell 的 Web 调试导出 | 仅本地诊断，不可进入 release 包 |

平台相关的原生后端仍由 target 条件隔离，不会因这些 feature 进入 WASM 依赖图。
完整矩阵与守卫见 [FEATURES.md](FEATURES.md)。

## 构建

```powershell
rustup target add wasm32-unknown-unknown
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release
```

常用变体：

```powershell
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release -A11y
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release -Shaping
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release -WebGl
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release -EditableMirror
```

本地调试构建（只用于开发，不是发布产物）：

```powershell
pwsh -NoProfile -File scripts/web-build.ps1 -Profile dev -DevTools
```

`-Profile release` 与 `-DevTools` 组合会被脚本直接拒绝。脚本按 workspace
`Cargo.lock` 匹配 `wasm-bindgen` CLI 版本（当前为 `0.2.129`），不依赖 `wasm-pack`。

构建输出目录：

| 目录 | 内容 |
|---|---|
| `www/pkg` | 默认浏览器包 |
| `www/pkg-a11y` | 带隐藏 ARIA 镜像的包 |
| `www/pkg-shaping` | 带复杂文本 shaping 的包 |
| `www/pkg-webgl` | 带 WebGL2 上屏的包 |
| `www/pkg-a11y-editable` | 实验性可编辑 ARIA 镜像包 |

这些目录都是生成物，不入库。Release 构建同时执行硬体积预算：`www/pkg`
1.5 MiB、`www/pkg-a11y` 1.75 MiB、`www/pkg-shaping` 2.25 MiB、`www/pkg-webgl`
1.5 MiB；`pkg-a11y-editable` 为实验性包，不进入发布预算矩阵。当前实测基线见
[PERFORMANCE.md](PERFORMANCE.md)。

## 无头浏览器冒烟

开发构建后，可用仓库内的无依赖 Node 脚本在真实 Chrome/Chromium 中启动
`debug.html`，验证 wasm 加载、固定字体加载、Canvas 2D 或 WebGL2 首帧、
运行时挂载和调试快照：

```powershell
pwsh -NoProfile -File scripts/web-build.ps1 -Profile dev -DevTools
node scripts/web-smoke.mjs

pwsh -NoProfile -File scripts/web-build.ps1 -Profile dev -DevTools -WebGl
node scripts/web-smoke.mjs --pkg-dir www/pkg-webgl --expect-backend webgl2
```

同一脚本可对 `-A11y` bundle 做隐藏 ARIA 镜像的 DOM 与 Chrome AXTree 冒烟：

```powershell
pwsh -NoProfile -File scripts/web-build.ps1 -Profile dev -A11y
node scripts/web-smoke.mjs --page a11y-form
```

该模式加载 `www/a11y-form.html` 与 `www/pkg-a11y`，先断言镜像容器的
`role="application"`、assertive live region、三个表单 textbox 的
label/required/invalid 状态、非敏感值可见、敏感密码只显示占位且 secret 不进入
镜像，以及 `form-summary` 的 table/row/cell 身份和 `aria-activedescendant`。
随后通过 DevTools Protocol `Accessibility.getFullAXTree` 读取 Chrome 实际
无障碍树，断言 application/alert/textbox/table/row/cell/columnheader 角色、
required/invalid 属性、活动单元格 idref，并再次确认 secret 不在 AXTree 中。
`--dump-ax <path>` 可保存原始 AXTree。AXTree 是浏览器读屏器消费的自动化表面，
但仍不等于键盘/IME、真人读屏器或完整交互验收。AXTree 模式需要 Node.js 22+
（使用内置全局 `WebSocket`），不需要额外 npm 依赖。

脚本只使用 Node 内置模块，通过本地 HTTP 提供 `www/pkg`（`application/wasm`）
与仓库内固定字体 fixture，要求 Chrome/Chromium 已安装；可用 `--chrome` 或
`CHROME_PATH` 指定路径。成功后输出 canvas 尺寸、backend、frame error 和截图路径。
没有浏览器时脚本返回非零；CI/无浏览器环境可显式使用
`--allow-missing-chrome` 记为 SKIP。

该脚本验证的是 dev/`-DevTools` 的 CPU Canvas 2D 与 WebGL2 路径；WebGL2 使用
无头 Chrome 的 SwiftShader 软件 GL，不等于真实硬件 GPU/驱动、上下文丢失恢复、
IME、真实鼠标/键盘交互、跨浏览器或真人读屏器验收。

## 运行

```bash
python -m http.server 8000 --directory www
```

页面：

- `index.html`：基础示例。
- `debug.html`：开发者诊断快照、语义树查询和 action trace。
- `a11y-form.html`：隐藏 ARIA 镜像和表单语义示例。

## 渲染路径

1. 框架把 UI 录制为后端无关场景。
2. 默认路径使用 CPU 软件光栅和 Canvas 2D `putImageData`。
3. 启用 `webgl` 后，使用 WebGL2 实例化绘制 SDF 矩形、渐变、文字和图片。
4. 字形仍由 CPU 光栅化进图集；WebGL2 负责几何、纹理和混合。
5. 上下文丢失时重建 GPU 资源并重传图片纹理。

## 浏览器集成

- Pointer Events 在拖出 canvas 后继续捕获拖拽。
- 高频 `pointermove` 在 DOM 边界合并为最新坐标。
- 连续 wheel delta 累积，不跨按钮或键盘事件合并。
- 隐藏 input 承接 IME；候选窗位置由浏览器控制。
- 文件拖放只暴露浏览器提供的 name/size/MIME，不暴露绝对路径。
- 运行时全屏使用标准 Fullscreen API，必须由用户手势触发。

## 显式字体（P2.4）

WASM 端只接受调用方显式提供的字体 bytes，不枚举系统字体，也不依赖浏览器
`FontFace` 或 CSS 字体匹配。字节与可选 collection face index 通过
`ExplicitFontRegistry`（`y901-backend-web`）管理，并绑定到当前
`FontContextIdentity`；相同 bytes 共享资源身份，同一 TTC/OTC 资源的不同 face
通过 `ResolvedFaceId.face_index` 区分。

保留的兼容导出：

- `y901_font_loaded(bytes)` / `y901_font_loaded_for(instance_id, bytes)`：
  安装/替换默认 primary（face 0）。
- `y901_font_fallback_loaded(bytes)` /
  `y901_font_fallback_loaded_for(instance_id, bytes)`：按注册顺序追加 fallback。

带 face index 与完整生命周期的导出：

- `y901_font_loaded_with_face(bytes, face_index)` 与
  `y901_font_fallback_loaded_with_face(bytes, face_index)`（以及 `_for` 变体）；
- `y901_font_register(family, weight, style, role, face_index, bytes)`（返回
  非零 `registration_id`）；
- `y901_font_replace(registration_id, family, weight, style, role, face_index, bytes)`；
- `y901_font_unregister(registration_id)` 与 `y901_font_clear()`。

`style` 为 `0 = Normal / 1 = Italic / 2 = Oblique`，`role` 为
`0 = Primary / 1 = Fallback`。字体目录无实际变化时不递增
`FontContextRevision`；实际变化单次递增并使 layout/shaped cache 失效。所有
`*_for` 变体只作用于指定 runtime 实例。

启用 `shaping` 后，Web 文本路径与桌面共用 shaped 布局、Unicode Bidi、私有
multi-fragment mapping 校验和私有 fallback resolver；字体解析与回退仍只使用
已显式注册的字体 bytes。未启用 `shaping` 时保持等宽兼容路径。

## 无障碍

启用 `a11y` 后，框架维护隐藏 ARIA 镜像，包含角色、名字、值、焦点和活动项。
Web 端不会把原生 input 的 `value` 复制到镜像，避免敏感文本泄漏。
`web-editable-mirror` 是实验性焦点面，不属于稳定 API。文本 selection/caret
由隐藏原生输入代理持有，只读 ARIA 镜像不复制；真实浏览器读屏器验收为
**NOT VERIFIED**。可用 `node scripts/web-smoke.mjs --page a11y-form` 对
序列化 DOM 与 Chrome AXTree（CDP）做无头冒烟，但该检查不能替代真人读屏器、
键盘/IME 或完整交互验收。

## 限制

- Web 是 T3 演示与触达层级，不是生产环境承诺。
- 浏览器内的独立 OS 弹层不可用。
- 剪贴板权限、全屏和 IME 行为受浏览器安全模型限制。
- 无头 Chrome 已对 dev/`-DevTools` 的 CPU Canvas 2D 与 WebGL2/SwiftShader
  bundle 做启动、字体加载与首帧冒烟（见 `scripts/web-smoke.mjs`）；真实硬件
  GPU/驱动、上下文丢失恢复、IME、真实交互、跨浏览器与真人读屏器验收仍为
  **NOT VERIFIED**，不能由编译、release 体积门禁或该冒烟脚本替代。
- 整屏动画仍受 CPU 软光栅限制。
- 不支持在浏览器中 spawn 进程；`TerminalWidget::attach_shell` 会返回错误。
- `system_theme()` 是媒体查询快照；`Options::theme_mode(ThemeMode::System)` 会监听
  `prefers-color-scheme` 与 `forced-colors` 的 `change` 事件并自动跟随内置主题。

## 调试

开发者构建使用 `-Profile dev -DevTools`，生产发布禁止启用。`www/debug.html`
暴露有界的统一快照和 action trace；`DevTools` 关闭时相关导出不会编译进产物。

相关文档：

- [TEXT_PIPELINE.md](TEXT_PIPELINE.md)
- [PERFORMANCE.md](PERFORMANCE.md)
- [PLATFORMS.md](PLATFORMS.md)
- [runbooks/web.md](runbooks/web.md)
