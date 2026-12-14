# Win32 调试探针

`desktop-debug` feature 提供 `DebugProbe`，用于抓取窗口已完成帧的阶段快照、
渲染统计和语义摘要。探针只在显式启用 feature 时编译。

排查顺序：

1. 先用普通构建确认窗口能启动。
2. 开启 `desktop-debug` 重新构建应用。
3. 从应用 Host 中绑定 `DebugProbe`，读取完成帧快照。
4. 对照 `docs/FRAMEWORK.md` 的渲染生命周期定位阶段。

发布构建不要启用调试 feature。X11 后端提供同一套 probe 接口，但当前以 Windows
路径为主要参考。
