# 平台支持

## 支持层级

| Tier | 平台 | 后端 | 承诺 |
|---|---|---|---|
| T1 | Windows 10/11 x86_64 | Win32 + D3D11 | 参考平台，发布阻断 |
| T2 | Linux x86_64 + X11 | X11 + 可选 EGL/GLES3 | 尽力支持 |
| T3 | Web / wasm32 | Canvas 2D 或 WebGL2 | 演示与触达 |
| 出范围 | macOS、原生 Wayland | 无 | 不承诺 |

Wayland 用户通过 XWayland 运行；这不是原生 Wayland 后端。

## Windows / Win32

- 直接调用 Win32、Direct3D 11 和系统输入/IME 接口。
- 默认构建不需要 Visual Studio、Windows SDK 或 C/C++ 编译器。
- 产物依赖 VC++ 运行库；干净机器缺少该运行库时需安装 redistributable。
- 支持 DPI、隐藏窗口、原生弹层、多窗口会话和桌面剪贴板。
- 无可用 GPU 或 D3D11 初始化失败时可回退软件渲染。

## Linux / X11

- 直接讲 X11 wire protocol；不链接 `libX11`、`xcb` 或 `xkbcommon`。
- 不编译 C/C++ 源码。
- 运行时按需加载系统 EGL/GLES3；加载失败时使用软件渲染 + MIT-SHM/PutImage。
- 需要可连接的 X server。无桌面环境可用 Xvfb。
- IME、多显示器、HiDPI 和剪贴板行为依赖系统 X server 和输入法配置。

系统图形库属于部署依赖，不是 Y901 的构建期 C 依赖。

## Web / wasm32

- 目标为 `wasm32-unknown-unknown`。
- 默认路径是 CPU 软光栅 + Canvas 2D 局部更新。
- 可选 `webgl` feature 使用 WebGL2 实例化绘制。
- 使用 Pointer Events、隐藏 input IME、标准 Fullscreen API 和浏览器剪贴板权限模型。
- 同页可创建多个 canvas/runtime。
- 浏览器内不支持独立 OS 原生弹窗，也不支持 spawn 进程。

Web 为 T3：可用性、性能和读屏体验不作为生产级承诺。

## 构建矩阵

```powershell
# Windows 主工作区
cargo check --workspace --all-targets

# wasm32
cargo check --workspace --all-targets --target wasm32-unknown-unknown

# Linux / X11
cargo check -p y901-backend-x11
```

完整 Web 构建见 `WASM.md` 和 `runbooks/web.md`。

## 零 C 边界

Y901 不编译 C/C++，也不依赖 `-sys` crate。例外只可能是操作系统 ABI 调用：

- Windows API 通过 `windows-sys` 声明。
- X11 通过协议字节和系统 ABI 调用。
- EGL/GLES3 通过运行时加载。

这不等同于“运行时不依赖系统图形库”，但构建期不会引入 C 工具链。

## 出范围

- macOS 后端。
- 原生 Wayland 后端。
- Android / iOS。
- 浏览器生产级读屏承诺。
- 彩色字形和完整复杂脚本排版的穷尽验证。
