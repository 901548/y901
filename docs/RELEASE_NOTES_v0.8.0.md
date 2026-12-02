# Y901 v0.8.0 发布说明

> 版本：`0.8.0`（2026-12-02） · 上一版：[`RELEASE_NOTES_v0.7.1.md`](RELEASE_NOTES_v0.7.1.md)（2026-12-01）
>
> **状态：已发布（2026-12-02）。** 12 个 crate 已上传 crates.io 且未 yank，
> tag `v0.8.0` 与 GitHub Release 已创建，下游 consumer 验证通过。
>
> 本文记录本版的 Web 多实例、交互契约与开发者调试面。

## 为什么是 0.8.0

`cargo semver-checks check-release --workspace --exclude y901-a11y --baseline-rev v0.7.1`
只报告 `y901-backend-web` 的破坏性变化；其余 crate 全部通过。破坏来自 Web
多实例所需的公开结构体字段、ARIA 初始化参数和自动 trait 变化，属于预期的
minor 破坏窗口，因此下一版按 `0.8.0` 发布，而不是继续使用 `0.7.x`。

## 破坏性变更

```text
auto_trait_impl_removed
  Present / WebGlRenderer / AriaMirror
  不再实现 Send、Sync、UnwindSafe、RefUnwindSafe

constructible_struct_adds_field
  WasmState 新增 instance_id / ime_id / fullscreen_error /
           pending_redraw / debug
  WasmWindow 新增 fullscreen_error

function_parameter_count_changed
  aria::init() -> aria::init(container_id, ime_id)

method_parameter_count_changed
  AriaMirror::new(doc, body) -> AriaMirror::new(doc, body, container_id, ime_id)
```

### 迁移

```rust
// v0.7.x
let (mut mirror, doc) = y901_backend_web::aria::init()
    .expect("页面需要 document.body");
let mut mirror = y901_backend_web::aria::AriaMirror::new(&doc, &body);

// v0.8.0，默认实例保持历史 DOM id
let (mut mirror, doc) =
    y901_backend_web::aria::init("y901-a11y", "y901-ime")
        .expect("页面需要 document.body");
let mut mirror =
    y901_backend_web::aria::AriaMirror::new(&doc, &body, "y901-a11y", "y901-ime");

// 多实例：容器和 IME id 必须按实例唯一
let (mut left, left_doc) =
    y901_backend_web::aria::init("y901-a11y-left", "y901-ime-left")
        .expect("页面需要 document.body");
```

`WasmState` 现在带实例级字段。外部若曾用结构体字面量构造，请改用
`WasmState::new` / `WasmState::new_with_id`；`WasmWindow` 的外部字面量构造
需要补 `fullscreen_error`。Web 的 `Present`、`WebGlRenderer`、`AriaMirror`
现在是单线程 DOM 对象：不要跨线程移动，不要要求 `Send` / `Sync`，也不要用
`catch_unwind` 捕获它们；每个 runtime 应在创建它的线程上使用并销毁。

## 新能力

### 同页多 canvas / 多 runtime

- 新增 `y901_start_on(canvas_id, instance_id)` 与
  `y901_shell::create_runtime_on(canvas_id, instance_id)`；旧单实例入口
  `create_runtime()` / `y901-canvas` / `y901-ime` / `#y901-a11y` 保持不变。
- 每个实例独立拥有事件队列、UI 树、rAF、IME、ARIA 容器与 Fullscreen 异步错误槽；
  浏览器剪贴板仍是 document 级共享资源。
- 默认实例继续使用 `y901-ime` / `#y901-a11y`；非空实例使用
  `y901-ime-left` / `#y901-a11y-left` 等命名空间，ARIA 节点 IDREF 只在本实例容器内解析。
- 新增 `y901_dispose_instance(id)`：只销毁指定实例并保留 canvas，之后可在同一 canvas
  上以新 id 重挂载；`y901_dispose()` 仍销毁页面上的全部实例。
- `www/multi.html` 与真实 Chrome CDP `multi` 模式验证双实例输入、焦点、
  ARIA 命名空间、事件探针隔离、重复挂载拒绝、单实例销毁与 canvas 重挂载。
  Firefox / WebKit Playwright 矩阵也覆盖双实例隔离。

### DOM 输入队列合并

- 高频 `pointermove` 只合并队尾连续的 `MouseMove`，保留最新坐标；遇到
  `MouseDown` / `MouseUp` 或键盘事件立即停止合并。
- 同帧、同坐标、同修饰键的连续 `wheel` 合并 delta；换坐标、换修饰键或遇到
  按钮 / 键盘事件即保持各自顺序。
- 真实 Chrome 同一 JS task 内实测 `pointermove` **48 → 1**、`wheel` **32 → 1**，
  合并后的滚轮 delta 正确累加；Firefox / WebKit 复跑无回归。

### Web 脏区增量通道转换

- 第一级像素缓存从 RGBA 改为软件后端原始 BGRA；先比较出真实脏矩形，再按上屏计划
  做 BGRA→RGBA 转换。
- 静态帧 `UploadPlan::Skip` 现在是**零通道转换**；局部更新只转换脏矩形；
  首帧、尺寸变化和大范围重绘才整帧转换。2D 与 WebGL2 共用同一份转换结果。
- 新增 4 条宿主机单测锁定脏矩形边界、`Skip` 零转换、`Full` 与旧路径等价以及
  BGRA 缓存增量更新；真实 Chrome 二十一步 smoke 与 WebGL2/2D 逐像素对拍无回归。

### Web 局部光栅化

- `SoftBackend` 新增 `clear_rects()`：只把 `UiTree` 声明的脏矩形洗成清屏色，
  并重置裁剪 / 变换 / 透明度栈；整屏 `clear()` 的像素结果不变。
- `WasmWindow` 不再对每个局部帧执行“整屏清屏 + `invalidate_all()` + 整树重绘”。
  full 脏区保持整屏重绘；局部脏区改为“清脏矩形 + 在脏区内局部重绘”。
- 必须先清脏区：半透明遮罩 / 淡入膜若直接叠在旧像素上会二次混合；内容移走
  露出的空白背景也需要清屏色覆盖，否则会留下旧块颜色。
- 新增 3 条测试，其中像素测试覆盖“块塌缩后暴露背景”并断言 Web 式局部路径
  与全量清屏 + 整树重绘逐字节一致。
- 真实 Chrome 二十一步 smoke 通过，WebGL2 与 2D 截图仍 `diff_pixels=0`。

### Web Tick 心跳

- Web rAF 循环此前只推进 `frame_step`，从不广播 `UiEvent::Tick`；Spinner、
  Skeleton、Tooltip、`TextInput` 光标闪烁与 Tabs 过渡在浏览器里停在首帧。
- 新增共享节拍 `y901_runtime::runtime::tick_period_ms`：有事件 / 动画工作、
  刚上屏或有 Tick 订阅者时 16ms，完全空闲时用 `Y901_IDLE_WAIT_MS`（默认 100ms）。
  桌面 `run_loop` 同样改用该函数，并把 Tick 订阅者计入等待判忙。
- Web 侧按 rAF `dt` 累加到 `tick_elapsed_ms`，到期广播 Tick；调试快照新增
  `debug.ticks` / `tickPeriodMs` / `tickElapsedMs` 与 `tree.tickSubscribers`。
- 新增 `www/ticks.html`、`y901_start_ticks()` 与 CDP `tick` 模式：250ms 内
  Tick / 帧 / 上传都至少增长 5，节拍为 16ms，且 canvas FNV 摘要确实变化。

### ARIA 镜像可操作化

- 隐藏 ARIA 容器通过长期存活的委托 `click` 监听器接收操作；DOM 回调只入队，
  下一帧由 `WasmRuntime` 转成 `UiEvent::Action { name: "click" }` 投给真实控件。
- 激活不搬移真实焦点，焦点仍留在 IME 桥；Chrome、Firefox、WebKit 均验证
  命令只产生一次且 `activeElement` 不离开 IME。
- 当前只映射 `click`；可编辑镜像、完整角色替换和真人浏览器读屏器验收仍未实现。

### 开发者调试面

- `www/debug.html` 与 wasm 诊断导出提供实例、树摘要、渲染器、Fullscreen、
  原始输入、Host 事件和最近帧阶段统计的统一快照：
  `y901_debug_snapshot_for(id)`、`y901_debug_set_enabled_for(id, on)`、
  `y901_debug_runtimes()`。
- 快照 `schemaVersion=1` 是开发诊断面，不承诺业务稳定 API；帧统计默认关闭，
  开启后才按帧采样，关闭即丢弃旧样本。
- 语义树检查器按需调用 `y901_tree_probe_for(id)`，生成 `id:` / `role:` /
  `action:` / `state:` / `prop:` / `flag:` 标签；页面和 Console 支持字符串、
  对象、谓词查询与精确过滤。
- 选中节点后可查看显式 action，填写 JSON 参数，并通过
  `y901_tree_action_for(id, node, action, args_json)` 走正常的
  `dispatch_to → drain_commands → Host::command` 链路。

### Action 参数契约

- `ActionSpec::validate_args(&args)` 统一校验：无参动作保持兼容，不限制参数；
  带参动作要求 `args` 为对象、包含声明的参数名，且 JSON 类型匹配
  `InputKind`；额外键允许存在。
- 诊断派发在调用控件前校验；缺参、错类型、非法 JSON、未知节点或未声明动作都返回
  `ok=false`，不产生命令。
- Tabs 的 `select(index)`、ContextMenu 的 `select(index)` 和
  Alert / EmptyState / ErrorState 的命令动作已与声明对齐；Checkbox / Switch
  同时接受 `click` / `toggle`。
- 真实 Chrome 验证 Tabs 缺参 / 字符串索引被拒绝、`index=1` 切页，
  ContextMenu `select(index=1)` 触发菜单项回调与 `overlays.dialog.ok`。

### WebGL2 上下文恢复

- `webgl` feature 增加运行期上下文丢失 / 恢复处理：收到 `webglcontextlost` 后
  重建 shader、program、VAO、纹理和缓冲对象，并强制下一帧整帧上传。
- 恢复帧走 WebGL2，保持画布上下文类型不变；真实 Chrome 实测
  `lost=1 restored=1 rebuilds=1`，恢复前后截图逐像素一致。
- WebGL2 仍是默认关闭的可选路径，产品级 WebGL/WebGPU 默认路径不在本版承诺内。

## 验证与证据

| 项目 | 结果 | 证据 |
|---|---|---|
| Windows 默认测试 | **1578 passed / 0 failed / 71 ignored / 225 targets** | `docs/evidence/numbers.txt` |
| Windows `--include-ignored` | **1649 passed / 0 failed** | `docs/evidence/numbers.txt` |
| Linux 全量（WSL2 + Xvfb） | 11/11 步 `EXIT_0`；**1537 passed / 0 failed / 35 ignored / 225 targets** | [`linux-verify-2026-12-02.log`](evidence/cross-platform/linux-verify-2026-12-02.log) |
| Windows 门禁 | **GATE OK (CACHED DB 0.6d; offline audit)**；clippy 0 警告；0 漏洞（6 条允许的 unmaintained 警告） | `target/gate-final-2026-12-02-v0.8.0-rc.log` |
| 真实 Chrome Web smoke | **21 步 PASS**（含 Tick 心跳、增量通道转换、局部光栅化与 `0.8.0-rc1` 缓存参数复验） | [`web-smoke-2026-12-02-v0.8.0-rc.log`](evidence/cross-platform/web-smoke-2026-12-02-v0.8.0-rc.log) |
| semver | `v0.7.1 -> v0.8.0`，11 个可比较 crate 全部 PASS | `cargo semver-checks ... --baseline-rev v0.7.1` |
| crate 打包 | **12/12 均可打包**；widgets 101 files / 1.1 MiB source / 296.4 KiB compressed | `scripts/check-packaging.ps1` |
| 发布前检查 | 完整门禁、版本一致性、semver 与 12/12 crate 打包全部通过 | [`release-readiness-v0.8.0-rc.log`](evidence/release-readiness-v0.8.0-rc.log) |
| crates.io | **12/12 个 crate 均为 `0.8.0`，`yanked=false`** | registry API |
| 下游 consumer | `check-consumer.ps1 -Version 0.8.0` 从 registry 拉包编译通过 | `scripts/check-consumer.ps1` |
| GitHub Release | tag `v0.8.0` 与 Release 已创建；docs.rs `0.8.0` 返回 200 | <https://github.com/901548/y901/releases/tag/v0.8.0> |
| Firefox / WebKit 矩阵 | Firefox 159.0 全 PASS；WebKit 27.2 除框架写系统剪贴板 SKIP 外 PASS | [`web-cross-browser-2026-12-02-v0.8.0-rc.log`](evidence/cross-platform/web-cross-browser-2026-12-02-v0.8.0-rc.log) |
| 像素哈希 | `0xF7455CCE7781A864` @ `400x220`，未变 | `docs/evidence/hash-baseline.txt` |
| wasm release 体积 | 门禁产物 **499,390 B** / 预算 1,048,576 B | gate 的 wasm 步骤 |

Web 浏览器证据均来自真实浏览器：

- Chrome 使用 CDP，覆盖真实 pointer / touch / keyboard / IME / clipboard /
  Fullscreen / ARIA AXTree / 多实例 / WebGL2 恢复；
- Firefox 与 WebKit 使用 Playwright；WebKit 是 Windows MiniBrowser，不等同于 Safari；
- Firefox 159.0 与 WebKit 27.2 也通过真实点击进入 / 退出 Fullscreen；
- “进入 Fullscreen 需要用户手势”子项由 Chrome / CDP 覆盖；Playwright 的
  `page.evaluate` 自带瞬时激活，因此 Firefox / WebKit 明确 SKIP；
- 非安全上下文缺少 `navigator.clipboard` 时走 `execCommand` 双向回环；
  CDP 权限拒绝路径被 Promise `catch` 接住，`unhandledrejection=0`。
- WebKit 的“框架写系统剪贴板”是环境限制，明确 SKIP，不冒充通过。

## 已知限制

- 真人浏览器读屏器验收、可编辑 ARIA 镜像、独立 OS 弹窗和产品级 WebGL /
  WebGPU 默认路径仍不在本版范围内。
