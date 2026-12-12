# 隐藏桌面后台测试

用于在 Windows 上把构建和测试放到**不可见的 Win32 Desktop** 执行。它不会切换
浏览器虚拟桌面，也不会把测试窗口、控制台或任务栏按钮放到用户当前桌面。

实现入口：`scripts/run-hidden.ps1`。脚本用 `CreateDesktop` 创建私有桌面，
再用 `CreateProcess(lpDesktop=...)` 启动目标进程；同时把进程设为 `Idle`，
默认 `CARGO_BUILD_JOBS=1`、`RUST_TEST_THREADS=2`，stdout/stderr 落到
`target/hidden-runs/`。这不是安全沙盒：仍是同一用户、同一会话，测试能访问
仓库和目标盘；只解决 GUI/CPU 对前台使用的干扰。

## 常用命令

在 PowerShell 里直接调用（逗号是 PowerShell 数组分隔符）：

```powershell
& .\scripts\run-hidden.ps1 -FilePath cargo -Arguments test,-p,y901-widgets,--lib
& .\scripts\run-hidden.ps1 -FilePath cargo -Arguments test,--workspace -Name workspace -TimeoutSec 1800
```

从 `pwsh -File` / CI 调用时用显式数组，避免原生参数把逗号拆错：

```powershell
pwsh -NoProfile -Command "& 'F:\Y901\scripts\run-hidden.ps1' -FilePath cargo -Arguments @('test','--workspace') -Name workspace"
```

检查运行结束后控制台只打印最后 8 行；完整日志：

```text
target/hidden-runs/<时间>-<Name>.out.log
target/hidden-runs/<时间>-<Name>.err.log
```

## 浏览器 / GUI 测试

`scripts/web-smoke.ps1` 使用 `--headless=new` 的 Chrome，可以在隐藏桌面里运行；
Chrome 的窗口和子进程同样不会出现在当前桌面。真实 GPU、前台输入、剪贴板焦点
或 `OpenInputDesktop` 相关验收若必须依赖交互桌面，只能显式加
`-Desktop Current`，并在不影响用户时运行；默认不要这样做。

隐藏桌面只隔离窗口可见性，不隔离输入注入、设备、网络或文件权限。需要 Windows
Sandbox/VM 级别的强隔离时应另起独立环境；本仓库的隐藏桌面运行器不承担安全边界。
