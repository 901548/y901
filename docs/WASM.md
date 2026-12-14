# Web / wasm32 后端

Y901 的 Web 后端面向 `wasm32-unknown-unknown`，与桌面后端共用布局、控件、语义树、
渲染场景和文本管线。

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
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release -DevTools
```

构建输出目录：

| 目录 | 内容 |
|---|---|
| `www/pkg` | 默认浏览器包 |
| `www/pkg-a11y` | 带隐藏 ARIA 镜像的包 |
| `www/pkg-shaping` | 带复杂文本 shaping 的包 |
| `www/pkg-webgl` | 带 WebGL2 上屏的包 |
| `www/pkg-a11y-editable` | 实验性可编辑 ARIA 镜像包 |

这些目录都是生成物，不入库。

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

## 无障碍

启用 `a11y` 后，框架维护隐藏 ARIA 镜像，包含角色、名字、值、焦点和活动项。
Web 端不会把原生 input 的 `value` 复制到镜像，避免敏感文本泄漏。

## 限制

- Web 是 T3 演示与触达层级，不是生产环境承诺。
- 浏览器内的独立 OS 弹层不可用。
- 剪贴板权限、全屏和 IME 行为受浏览器安全模型限制。
- 真人读屏器验收不能由自动化 AxTree 检查替代。
- 整屏动画仍受 CPU 软光栅限制。
- 不支持在浏览器中 spawn 进程；`TerminalWidget::attach_shell` 会返回错误。

## 调试

开发者构建使用 `-DevTools`，生产发布不要启用。`www/debug.html` 暴露有界的统一
快照和 action trace；`DevTools` 关闭时相关导出不会编译进产物。

相关文档：

- `TEXT_PIPELINE.md`
- `PERFORMANCE.md`
- `runbooks/web.md`
