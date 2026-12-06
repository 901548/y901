# Y901 v0.11.0 发布说明

> **状态：0.11 发布快照（待发布 tag）。** 本文是 0.11 发布树的冻结说明，
> 不随当前 `main` 自动漂移；发布验证数字来自
> [numbers-v0.11.0-release-snapshot.txt](evidence/numbers-v0.11.0-release-snapshot.txt)
> 与 `test-baseline.txt` 的同日历史记录。当前 `main` 已包含未发布的 0.12 M1
> 改动，两者数字不同，见下文“当前 main 差异”。
> `0.10.0` 是上一版；`v0.11.0` 尚未提交/tag/发布，最终 tag 前必须在 release
> commit 上重跑门禁。

## 重点：Form / FormField 聚合校验

新增 `y901_widgets::Form` 控制器，把跨字段校验、错误汇总与首个无效字段聚焦
从业务代码收口到框架：

- `Form` / `FormReport` / `FormFieldError` / `FormValidation` 提供按注册顺序
  汇总字段错误、同字段保留首错、未注册错误追加、`summary` / `summary_with`
  与稳定 JSON 投影；
- 校验规则支持 `required` / `ensure` / `min_chars` / `max_chars` / `error`；
  `Form` 不读取具体输入控件，密码原文和业务值仍只由应用持有；
- `validate_and_apply` 把错误文案与无效态写回 `FormField`，字段显隐变化会
  请求重排，并聚焦首个可聚焦的无效字段；
- `apply` 保留提交时聚焦首个错误字段的行为；`apply_without_focus` 和
  `focus_first_invalid` 将“写回错误”与“抢焦点”拆开，适合实时校验；
  重复 `apply` 幂等，不会在错误状态未变化时反复抢走用户焦点；
- `FormField` 补上 `is_required` / `is_invalid` / `error_text` / `focus_target`
  访问器；语义投影仍指向首个可聚焦后代，可穿过 `Flex` 等普通容器，并跳过
  关闭的子树而保留 disabled 语义；
- `Form` 已进入 `y901_widgets::prelude` 与 `y901::prelude`，示例
  `cargo run -p y901-shell --example form_field` 已切换到聚合校验。

```rust
let mut form = Form::new()
    .field("form.email")
    .field("form.password");

let valid = form.validate_and_apply(&mut tree, |v| {
    v.required("form.email", &email, "请输入邮箱");
    v.ensure("form.email", email.contains('@'), "邮箱格式不正确");
    v.required("form.password", &password, "请输入密码");
});
```

实时校验场景建议使用 `apply_without_focus`；提交按钮再调用 `apply` 或
`focus_first_invalid`。Form 集成测试和 FormField 访问器测试已覆盖重复注册、
空 id、未注册字段写回、清除延迟、校验失败返回 `false` 与焦点行为。

## 重点：浮层命中、捕获与焦点安全

浮层事件路由已从“只投给浮层根”改为完整的树内语义：

- 位置事件先对浮层子树做最深控件命中，再走
  `Capture → Target → Bubble`；子控件不再被浮层根遮蔽；
- 顶层模态浮层隔离 `MouseMove` / `MouseUp` / `Wheel` / `FileDrop`，
  低层浮层、背景与背景 pointer capture 都不会穿透；
- dismiss guard 阻止“点击浮层外关闭浮层”后的配对 `MouseUp` 落到背景；
- 指针捕获按主树 / 浮层 owner 分开保存；`close_popup` /
  `close_all_popups` 会原子清理捕获并调用新增的
  `Widget::pointer_capture_lost()`，避免控件在浮层销毁后保留拖拽状态；
- `Focus(true)` 被 veto 时回滚旧焦点；若回滚目标再次 veto，则清空树焦点，
  不让焦点留在两个节点之间；
- 隐藏浮层不再接收键盘 / Action，也不会生成原生弹层表面；
- `UiTree::duplicate_ids()` 同时扫描主树与全部浮层；`add_node` /
  `insert_node` / `open_popup` / `open_modal_popup` 拒绝跨层或子树内部重复
  ID，关闭浮层后其 ID 可以复用；
- Win32 / X11 原生弹层仍只托管最上层、非模态且越出客户区的浮层；控件、
  焦点与语义树只有一份，弹层关闭后按平台路径释放抓取与表面。

## 重点：Semantics 敏感字段脱敏

- `Semantics` 仍通过 `sensitive` 标记敏感节点，但 `Debug` 改为手写实现；
  敏感节点的 `value` / `description` / `props` / `state` 不再因为调试输出
  泄漏；
- `UiTree::snapshot_json()` 对 `sensitive = true` 的节点把 `value` /
  `description` 输出为 `<redacted>`，把 `state` / `props` 清空为 `{}`；
  与 Web ARIA 镜像和 AccessKit 的敏感值处理保持一致；
- `poll_subscriptions()` 的增量 `state_changed.patch` 也走同一脱敏规则：
  敏感节点的值、描述与状态变化不会把原文推给 RPC 订阅者；AccessKit /
  ARIA 的 `description` 同样只输出固定占位；
- `FormField` 的外层 group 会继承密码子控件的 `sensitive`：group 的
  `snapshot_json()`、AccessKit 与 ARIA 描述统一输出脱敏占位，group props
  不再携带错误原文；
- 非敏感节点的调试信息仍可用于开发者定位，读屏器语义也不因脱敏而隐藏节点
  的存在、角色和可交互状态。

## 重点：Windows 会话结束生命周期

- 新增 `Options::on_session_end_query` 构建器；Win32 在
  `WM_QUERYENDSESSION` 同步执行应用守卫，普通注销 / 关机可由应用返回
  `false` 否决；
- 关键关机由系统强制放行，但仍通知应用原因；应用不能把关键关机当作普通
  可取消请求；
- `WM_ENDSESSION` 生成 `RawEvent::SessionEnd`，运行时先调用
  `Host::on_session_end`，再执行不可否决的确定性收尾；
- `WM_ENDSESSION` 的 `wParam == 0` 会撤回尚未消费的最终事件；
  `wait_events` 遇到 `WM_QUIT` 时也会先 drain 同轮事件，再进入 forced-close，
  避免丢掉同一批输入或会话结束通知；
- `PENDING_NCCREATE` 现在按 HWND + `WindowLifecycle` 身份配对，构造失败不会
  清理同线程其它窗口；`WM_NCDESTROY` 不再投递会污染后续窗口的
  `WM_QUIT`。新增幂等 `try_close()`：旧 `Window` 在 HWND 被系统复用后执行
  `close` / `Drop` / `set_fullscreen` 都不会触碰新窗口。

当前只有 Win32 产生会话结束查询 / 事件；X11 与 Web 不伪造该能力。

## 重点：D3D11 GPU timestamp 与 `gpu_execute`

- D3D11 后端新增自研 COM 声明：`D3D11_QUERY_TIMESTAMP_DISJOINT` 加两个
  `D3D11_QUERY_TIMESTAMP`，在统计开启时测量本帧 draw + blit 的真实 GPU
  执行时间；
- 查询对象随设备重建创建和释放；创建失败不阻断渲染，统计交付
  `frame_unavailable`，不会把不可测伪装成 0；
- `GetData(flags = 0)` 返回 `S_FALSE` 时轮询，disjoint / start / end 三次
  查询**共用一个 2 秒 deadline**，任一步超时立即放弃后续查询；轮询用 1ms
  短睡眠而不是忙等，发生在 CPU submit 收口之后；默认渲染路径不提交或读取
  query；
- `StageTimes::gpu_execute` 现在可在 D3D11 上报 `Measured` 值；
  `backend_stage_sum()` 排除与 CPU submit 并发的 GPU 区间，避免阶段和大于
  `window.render` 墙钟；
- 本机 420×240 帧实测 `gpu_execute = 55.296µs`；`compositor` 仍明确为
  `Unavailable`，因为 DWM 合成在 `Present` 返回后异步发生，没有完成回执。

## 重点：Web action 调试脱敏与 WebGL 硬件断言

- 新增 `A11yActionWithArgs` 与 `take_actions_with_args()`；动作参数在派发前
  继续按目标控件的 `ActionSpec` 校验；
- `A11yActionWithArgs` 的 `Debug` 将 `args` 固定显示为 `<redacted>`，
  `target` / `name` 保持可读，公开字段、构造器与派发行为不变；
- 历史 `A11yAction`、`take_actions()` 保留；`take_actions()` 消费同一队列，
  只返回 `target/name`，会丢弃参数，不能和带参入口重复取；
- Web smoke 对 WebGL `UNMASKED_VENDOR` / `UNMASKED_RENDERER` 做硬件断言，
  不再把 SwiftShader 等软件 WebGL 当成硬件通过；软件 WebGL 只能通过
  显式 `-AllowSoftwareWebgl` 或
  `Y901_WEB_SMOKE_ALLOW_SOFTWARE_WEBGL=1` opt-in；
- Web 永久校验公告 live region 使用稳定的
  `data-y901-live-region="true"` 标记与实例级 id `{container_id}-live`；
  CDP 探针按标记和 backend DOM node id 精确匹配，不再猜测
  `[role="alert"]`，并对敏感错误文案做 DOM / IME / AX 全链路泄漏扫描；
- 镜像内容会在语义变化时重建，因此 AX 断言改用角色 + 可访问名字定位当前
  FormField group，不把一次性的 backend node id 当成跨帧稳定标识；
- 真实 Chrome smoke 的 WebGL2 场景、上下文丢失/恢复、多实例与硬件断言均
  已有证据；跨浏览器仍保留 Firefox / WebKit 的可选验收矩阵。

## 重点：文本 shaping 上下文、Bidi 视觉 run 与回退字形

- `y901_render::text::visual_runs()` / `VisualRun` 现在处理所有段落，保留每个
  run 的段落区间、基础方向与嵌入层级；`visual_runs_of()` 继续提供轻量区间
  接口；
- `ShapeContext` / `shape_run_with_context()` 让生产路径显式传入 Bidi 方向与
  脚本，避免子 run 由 shaper 重新猜测属性后排到错误一侧；
- `ShapedLayout` / `shape_text()` 统一 Soft、GPU 与文本度量的 shaped 布局
  入口，按 Bidi run + 脚本 + 字体面切分，并保留 cluster 到源字符的映射；
- 回退字体缩小渲染的 mip 现在从 `key.face` 对应的字体数据重新光栅化，不再
  错误复用主字体数据；新增 `fallback_mips` 回归；
- Soft 与 GPU 共用 shaped 布局缓存，`set_font` 后缓存失效，避免切换字体后
  复用旧字形布局。

## 其他修复与兼容性

- 旧 Win32 事件源在 `WM_QUIT` 时保留 forced-close 标记并 drain 同轮事件；
- FormField 的标签、帮助、错误、必填与无效态继续投影到第一个可聚焦后代；
  `snapshot()` 与 `snapshot_json()` 共用同一份语义投影；
- X11 原生弹层继续复用主窗口 keymap / IME / repeat，关闭时按
  `UngrabKeyboard` → `UngrabPointer` → `FreeGC` → `DestroyWindow` 的顺序
  清理；真实 X server 回归覆盖指针、键盘、弹层内子控件、外部 dismiss 与
  抓取释放；
- X11 `run_many` 的窗口工厂调用现在与 Win32 一样按索引串行排序；线程调度
  不再改变 `Host` 初始化顺序，提前失败或跳过的窗口也不会阻塞后续窗口；
- 浮层节点与主树一致执行 `on_mount` / `on_unmount` 和纹理释放；语义订阅
  能查询浮层内节点，浮层关闭后的失效订阅会在下一次 poll 中清理；
- Web 手写事件监听器析构时按真实事件类型调用 `removeEventListener`；
  IME 与敏感控件查找会同时覆盖浮层子树，`aria-description` 不泄露敏感
  描述；
- 架构门禁在重定向 stdio 下显式按 UTF-8 读取 `cargo metadata`，避免中文
  crate 描述被本地 ANSI 解码后破坏 JSON；已在隐藏窗口 + 重定向路径验证；
- GPU / 字体环境相关的测试跳过统一为带类别的 `SKIP[GPU]:` / `SKIP[ENV]:` +
  `%TEMP%\y901-test-skips.txt` 双留痕；`d3d_image`、`grid_image_gpu`、字体回退与 `rebuild_reuploads_atlas`
  不再能静默算通过。门禁负责静态检查，`scripts/run-include-ignored.ps1`
  在完整 ignored 轮统计 marker 并要求 `SKIPS=0`；
- 发布脚本收紧：`check-release-readiness.ps1 -SkipGate` / `-SkipPackaging`
  明确返回 `INCOMPLETE`（exit 2）；`publish-crates.ps1` 真发布要求 `HEAD`
  精确指向 `v<version>` annotated tag，并默认强制运行在线门禁；
- 本说明不列出公开 API 删除项。既有文本输入、Table、ListView、FormField
  等控件构造器与事件行为保持不变。

## 从 0.10.0 升级

`0.11.0` 相对 `0.10.0` 是一次 minor bump。多数新增 API 为增量；但
`RawEvent::SessionEnd` 会让下游穷举 `match` 需要新增分支，`FrameStats`
新增字段会让依赖结构体字面量的代码源码不兼容。0.x 的 minor 允许这类
源码不兼容；其余新增 API 为增量。以下行为收紧需要应用侧确认：

- 升级版本后可使用 `Form` / `FormReport` / `FormFieldError` /
  `FormValidation`、`Form::apply_without_focus`、`Form::focus_first_invalid`、
  `Widget::pointer_capture_lost()` 与 `UiTree::duplicate_ids()`；都不要求
  现有控件改构造方式；
- `A11yActionWithArgs` / `take_actions_with_args()` 是新增接口；旧的
  `A11yAction` 两字段结构体字面量和 `take_actions()` 仍可用。若同一帧先调
  `take_actions()`，参数已经随队列被消费，之后不能再从
  `take_actions_with_args()` 取到；
- `Options::on_session_end_query` 通过构建器设置；`Options` 字段仍私有，
  推荐继续使用 `Options::new(..)` / `Options::sized(..)`，无需结构体字面量
  迁移；
- `StageTimes::gpu_execute` 是 `Option<Duration>`：D3D11 可测时可能出现
  `Some`，CPU / X11 / Web 或本帧未打点时应按 `None` / unavailable 处理，
  不能把 `None` 当成 0；`backend_stage_sum()` 不包含该并发 GPU 区间；
- 复杂文本新增 `ShapeContext` / `shape_run_with_context()`、`ShapedLayout` /
  `shape_text()`、`VisualRun` / `visual_runs()`；`shape_run()` 仍保留，
  但生产路径应使用带显式上下文的入口；
- 重复 ID 现在会在主树和浮层中统一拒绝。升级前请清理既有重复 id；
  关闭浮层后其 id 才会被释放并可复用；
- 隐藏浮层不再接收键盘 / Action，也不再生成原生表面；依赖隐藏浮层接收
  事件的代码应显式关闭或移除该浮层；
- 敏感 `Semantics` 的调试/JSON 输出会显示 `<redacted>`，依赖旧明文调试输出
  的日志工具需要适配；
- 自定义拖拽控件应覆写 `Widget::pointer_capture_lost()` 清理半完成手势；
  默认实现是 no-op，因此旧代码可以编译，但不会自动获得捕获丢失通知。

发布后可按下述方式使用（当前工作树尚未发布）：

```toml
[dependencies]
y901 = "0.11.0"
```

## 0.12 预备加固与剩余边界

以下两项原计划留到 0.12，现已在当前工作树完成：

- **Win32 同线程窗口重建**：`WM_NCDESTROY` 不再无条件
  `PostQuitMessage(0)`；`PENDING_NCCREATE` 保存 HWND + 生命周期身份，
  失败清理与关闭路径都经过 `take_shared_if_lifecycle` 校验，
  `try_close()` 可安全重复调用；
- **D3D11 设备丢失重试的 GPU 计时**：每次 attempt 开始前快照
  `gpu_execute` / `gpu_failed`，被 `Present` 淘汰的尝试会回滚这份快照，
  只有最后一次成功尝试的 timestamp 进入最终统计。

仍保留的已知边界：

- D3D11 `compositor` 仍没有 DWM 完成回执，不能把异步合成时间伪装成
  可测阶段；
- X11 混合 DPI / 多显示器边缘夹取、真实 IBus/Orca 人工交互仍未完全覆盖；
- 自定义拖拽控件应覆写 `Widget::pointer_capture_lost()` 清理半完成手势。

## 验证

### 0.11 发布快照数字（历史；不随 main 自动更新）

Windows（0.11 发布快照，默认测试口径）：

```text
0.11 发布快照（历史）：1878 passed / 0 failed / 77 ignored / 243 targets
0.11 发布快照（历史）：1955 passed / 0 failed with --include-ignored
INCLUDE_IGNORED=0 SKIPS=0（marker 不存在）
```

完整 ignored 轮输出 `INCLUDE_IGNORED=0 SKIPS=0`，无跳过 marker；该快照由
`docs/evidence/gate-v0.11.0-final-2026-12-05.log` 保留。

Linux（0.11 发布快照，WSL2 / Ubuntu 22.04 + Xvfb，隔离 target）：

```text
11/11 验收步骤 EXIT_0 / LINUX VERIFY: OK
0.11 发布快照（历史）：Linux 1837 passed / 0 failed / 40 ignored / 243 targets
real_window 40 passed / 2 ignored
golden 37 passed
AT-SPI 73 passed + 1 doctest
X11 GPU 4/4，X11 clippy -D warnings PASS
```

完整门禁（0.11 发布快照，在线 audit）：

```text
GATE OK（在线 audit）
pixel hash 0xF7455CCE7781A864 @ 400x220 未变
wasm 499,390 B
audit 0 vulnerabilities
```

### 当前 main 差异（0.12 M1 混合树，不是 0.11 发布数字）

以下数字只描述当前 main 的 0.12 M1 混合树，不进入 0.11 发布快照、tag 或 crates.io 发布记录。

当前 main（0.12 M1 混合树；同步自 `numbers.txt`）：**2162 passed / 0 failed / 97 ignored / 266 targets**；`--include-ignored` **2259 passed**。

当前 main Linux（同步自 `linux-numbers.txt`）：**2102 passed / 0 failed / 40 ignored / 266 targets**。日志带 `HEAD=b2f07c1` / `WORKTREE_DIRTY=663` 戳、15 步全 0 且 `SKIP_COUNT=0`；平台验收通过，但工作树仍脏，release readiness 仍需干净树重跑。

证据：

- 0.11 发布快照数字：[numbers-v0.11.0-release-snapshot.txt](evidence/numbers-v0.11.0-release-snapshot.txt)
- 0.11 Windows 最终门禁：[gate-v0.11.0-final-2026-12-05.log](evidence/gate-v0.11.0-final-2026-12-05.log)
- 0.11 发布就绪自动检查：[release-readiness-v0.11.0-final-2026-12-05.log](evidence/release-readiness-v0.11.0-final-2026-12-05.log)
- 当前 main Windows/Linux 计数：[numbers.txt](evidence/numbers.txt)、[linux-numbers.txt](evidence/linux-numbers.txt)
- Linux 全量验收（带 `HEAD=`/`WORKTREE_DIRTY=` 戳；工作树仍脏）：[linux-verify-2026-12-06-m5a-fixed.log](evidence/cross-platform/linux-verify-2026-12-06-m5a-fixed.log)
- 当前树 12/12 crate 打包校验：[packaging-m5a-2026-12-06.log](evidence/packaging-m5a-2026-12-06.log)
- 当前树全量门禁：[gate-m5a-2026-12-06-current2.log](evidence/gate-m5a-2026-12-06-current2.log)
- 在线 cargo deny 尝试（GitHub advisory fetch 失败，仍 BLOCKED）：[cargo-deny-online-m5a-2026-12-06.log](evidence/cargo-deny-online-m5a-2026-12-06.log)
- X11 测试 helper fail-closed 定向复验：[linux-x11-marker-failclosed-2026-12-05.log](evidence/cross-platform/linux-x11-marker-failclosed-2026-12-05.log)
- D3D11 GPU timestamp：[render-stats-gpu-timestamp-2026-12-05.log](evidence/render-stats-gpu-timestamp-2026-12-05.log)
- Linux render stats 定向复验：[linux-render-stats-gpu-timestamp-2026-12-05.log](evidence/cross-platform/linux-render-stats-gpu-timestamp-2026-12-05.log)
- Form/FormField Linux 定向验证：[linux-form-validation-2026-12-04.log](evidence/cross-platform/linux-form-validation-2026-12-04.log)
- Web Chrome smoke（2026-12-06 最终复跑 PASS）：[web-smoke-2026-12-06-final.log](evidence/cross-platform/web-smoke-2026-12-06-final.log)

## 发布状态

当前状态是 **工作树 / 待发布**。版本号、提交、tag、crates.io 上传与
GitHub Release 均未在本文中声明为已完成；版本 bump 已完成。历史最终门禁
`GATE OK` 与发布就绪自动项全通过见 0.11 快照证据；本轮 gate P1 修复后必须在
最终 release commit 上重跑，旧证据不能替代修复后复检。`cargo semver-checks`
基线 `v0.10.0` 通过。2026-12-06 当前 readiness 为 **FAILED / BLOCKED**：
除提交工作树、创建 annotated `v0.11.0` tag、上传 crates.io 外，gate cached
audit 与 `cargo deny` 的 GitHub 网络失败、Linux 脏树也仍是阻塞项；详见
`docs/evidence/release-readiness-2026-12-06.log`。GitHub Release 在 crates.io
发布后创建。

README 顶部的 v0.11.0 说明链接指向 GitHub `main`，会在 release commit 推送后
生效；本地文件已存在。当前工作树中的验证数字与门禁结果仍需随 release commit
一并归档。
