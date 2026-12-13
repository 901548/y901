# Y901 无障碍验收清单

> **2026-12-10 更新：当前 0.14 工作树 Win32/UIA smoke 9/9 PASS。**
> `scripts/a11y-smoke.ps1` 在真实交互桌面上依次跑完 9 个原生弹层用例，
> 覆盖 UIA 独立根、动作回派、弹层局部 bounds、三层 z-order、焦点/IME 路由、
> 外部销毁重建与整栈回退；证据
> [`evidence/a11y-smoke-2026-12-10.log`](evidence/a11y-smoke-2026-12-10.log)。
>
> 2026-12-10 解锁后已重跑真实 NVDA 音频/ASR 并得到功能层 **PASS**：交互桌面预检为
> `Default`、无 `LockApp`/`LogonUI`；真实 NVDA 2026.2 驱动 36 个 UIA 后代，
> 默认 Realtek 扬声器回环 118 s（48 kHz / 双声道，peak≈0.971、RMS≈0.047、
> `non_silent=True`），Whisper `large-v3-turbo` 在 CUDA/float16 下识别为中文
> （probability=1，17 段），末行 `NVDA_AUDIO_SMOKE_OK`。证据
> [`evidence/cross-platform/a11y-nvda-audio-windows-2026-12-10.log`](evidence/cross-platform/a11y-nvda-audio-windows-2026-12-10.log)。
> 但该归档产生于 provenance 加固前，缺少 `HEAD`、`WORKTREE_DIRTY`、
> `SCRIPT_SHA256`、`NVDA_SHA256`、`DEMO_SHA256` 与 WAV `sha256`；当前证据还
> 必须写入 `SCRIPT_PATH`、`NVDA_PATH`、`DEMO_PATH`，严格
> `check-release-readiness.ps1` 会对这些路径指向的实际文件重新计算 SHA-256 并
> 与日志逐项比对，同时要求 `wav=` 指向的本机 WAV 真实存在且 SHA-256 匹配。
> 必须在干净工作树重跑并生成新日志/WAV 后，才能勾选发布项，不能手工补旧文件。
> 此前锁屏运行留下的
> `NVDA_AUDIO_SMOKE_FAILED` 记录已被本次通过日志覆盖；这仍是机器语音/ASR
> 证据，不是人耳对重音、停顿与自然度的主观验收。
>
> 已新增共享预检
> [`scripts/interactive-desktop-preflight.ps1`](../scripts/interactive-desktop-preflight.ps1)：
> 同会话发现 `LockApp`/`LogonUI`、`OpenInputDesktop` 失败或输入桌面不是
> `Default` 时，音频与 Web 两个 NVDA 脚本会在构建、启动 NVDA、启动 Chrome
> 或录音之前清理旧 PASS/WAV/ASR/证据 JSON，写入带 `HEAD`、脏树与脚本哈希的
> `NVDA_AUDIO_SMOKE_SKIP` 证据，并以 0 退出；环境 SKIP 不会保留旧 PASS。
> 后续复跑仍应使用
> `powershell -NoProfile -File scripts/nvda-a11y-audio-smoke.ps1 -Asr` 并取得
> 新的 `NVDA_AUDIO_SMOKE_OK`；发布级检查只接受当前干净树的新证据。
>
> Win32 微软拼音验收复用同一预检：锁屏、安全桌面、微软拼音 TIP 未安装或输入法
> 未启用时，`scripts/win32-ime-acceptance.ps1` 会先清理旧日志/结果/截图，再写入
> `win32-ime-skip.json`（含 `HEAD`、`WORKTREE_DIRTY`、脚本 SHA-256 与
> `scriptPath`）并退出 0；成功结果还写入 `executablePath`，readiness 会重算
> 两个实际文件的 SHA-256，缺失或不匹配均 FAIL。
> 该文件只表示环境未执行；有效且绑定当前干净树的 SKIP 在
> `check-release-readiness.ps1` 中显示为 **BLOCKED**，缺字段或 HEAD/脏树不符
> 仍是 FAIL，绝不会当作 `WIN32_IME_SMOKE_OK` 通过。
>
> **2026-12-07 更新：Web 真实 NVDA 镜像路径双断言已通过。**
>
> `scripts/nvda-web-smoke.ps1 -Mirror` 在真实 NVDA 2026.2 + 真实非 headless
> Chrome 中打开实验多行镜像页。CDP 键入后 widget、镜像 DOM、AX value 均为
> `第一行\n第二行nvda镜`；Chrome UIA 对“备注”执行真实 `SetFocus()`，NVDA
> `speech.speak` 实际出现“备注 / 编辑框 / 多行 … / 镜”；随后只读 CDP
> 确认无障碍焦点建立后正文未丢，末行 `NVDA_WEB_MIRROR_SMOKE_OK`。默认隐藏代理路径
> 同日复跑也通过真实 UIA 鼠标点击 + `NVDA+Tab` 读回“当前值：替换 完成”，
> 末行 `NVDA_WEB_SMOKE_OK`。证据：
> [`evidence/cross-platform/a11y-nvda-web-mirror-2026-12-07.log`](evidence/cross-platform/a11y-nvda-web-mirror-2026-12-07.log)、
> [`evidence/cross-platform/a11y-nvda-web-2026-12-07.log`](evidence/cross-platform/a11y-nvda-web-2026-12-07.log)。
>
> 同日实验镜像另通过真实 Chrome `Ctrl+C` / `Ctrl+V`：单行与多行镜像都只插入
> 一次外部文本，`Ctrl+Z` / `Ctrl+Y` 由框架撤销栈回写正文、镜像与 AX value；
> Windows CRLF / CR / U+2028 / U+2029 在剪贴板入口统一为 LF，末行
> `WEB EDITABLE MIRROR SMOKE: PASS`。证据：
> [`evidence/cross-platform/web-smoke-2026-12-07-editable-clipboard-undo.log`](evidence/cross-platform/web-smoke-2026-12-07-editable-clipboard-undo.log)。
>
> 默认隐藏代理路径的完整 Chrome smoke 也在 0.12.0 发布树末行
> `WEB SMOKE: PASS`；敏感 IME 日志只记录长度字段，不记录样例原文。证据：
> [`evidence/cross-platform/web-smoke-2026-12-07-final.log`](evidence/cross-platform/web-smoke-2026-12-07-final.log)。
>
> **2026-12-06 更新：Web 默认隐藏代理的 NVDA 机器语音验收已通过。**
>
> `scripts/nvda-web-smoke.ps1` 启动真实 NVDA 2026.2 与真实非 headless Chrome，
> 让 Chrome 持有前台焦点，再用现有 CDP 探针驱动 B2 多行 `TextArea` 代理。
> NVDA 的 `speech.speak` 日志实际出现了“备注 / 编辑框 / 多行 /
> 当前值：第一行 第二行你 / 第二行你”“切换目标 / 编辑框 / 当前值：tail / tail”
> 与“备注 / 编辑框 / 多行 / 当前值：替换 完成 / 完成 已选择”，脚本末行
> `NVDA_WEB_SMOKE_OK`。证据：
> [`evidence/cross-platform/a11y-nvda-web-2026-12-06.log`](evidence/cross-platform/a11y-nvda-web-2026-12-06.log)、
> [`evidence/cross-platform/a11y-nvda-web-run-2026-12-06.log`](evidence/cross-platform/a11y-nvda-web-run-2026-12-06.log)。
>
> **边界**：这是真实 NVDA 进程对真实 Chrome 焦点与 AXTree 的机器语音事件，
> 不是人耳对重音、停顿、自然度的主观验收；也不是 Safari/macOS 或真实 OS
> 输入法候选窗验收。Web 仍保持 Tier 3。
>
> 同一轮 Web smoke 还完成 M5-A：textbox 镜像声明
> `aria-readonly="false"`、多行声明 `aria-multiline="true"`，真实 Chrome
> AXTree 断言镜像 `focused=false`、原生多行代理 `focused=true`。镜像 AX value
> 的换行会被 Chrome 折叠为空格，完整正文仍以原生代理为准。证据
> [`evidence/cross-platform/web-smoke-2026-12-06-mirror-editable-semantics.log`](evidence/cross-platform/web-smoke-2026-12-06-mirror-editable-semantics.log)。
>
> **2026-12-08 更新：0.13.0 NVDA 音频/ASR 复验通过。** 真实 NVDA 2026.2 +
> OneCore `MSTTS_V110_zhCN_HuihuiM` 驱动 `a11y_demo`，默认 Realtek 扬声器
> WASAPI 回环录制 118 s，`non_silent=True`；滑杆按 UIA `SmallChange=0.01`
> 动态验收 `0.75→0.76`，数值框 `42→43→44`，树节点 `配置→网络`，末行
> `NVDA_AUDIO_SMOKE_OK`。WAV sha256 见证据日志。
> 证据：[`evidence/cross-platform/a11y-nvda-audio-windows-2026-12-08.log`](evidence/cross-platform/a11y-nvda-audio-windows-2026-12-08.log)。
>
> **2026-12-01 更新：UIA 动作与 NVDA 语音事件已机器取证。**
>
> - UIA 动作 smoke 在 `a11y_demo` 上验证：焦点进入按钮后树仍为 39 个后代；
>   按钮 Invoke 后状态行变为「已保存 1 次」；Checkbox Toggle 后为 `On`；
>   Slider SetValue 后为 `0.75`；最终 `focus-check=OK`。
>   证据：[`evidence/cross-platform/a11y-uia-windows-2026-12-01-action-smoke.log`](evidence/cross-platform/a11y-uia-windows-2026-12-01-action-smoke.log)。
> - NVDA 2026.2 的 `speech.speak` 事件日志出现了标题、保存按钮、状态行「已保存 1 次」、
>   复选框、滑杆、编辑框与树，脚本标记 `NVDA_SPEECH_OK`。
>   证据：[`evidence/cross-platform/a11y-nvda-windows-2026-12-01.log`](evidence/cross-platform/a11y-nvda-windows-2026-12-01.log)。
> - **2026-12-01 18:19 实机 NVDA 音频回环**：启动真实 NVDA 2026.2 +
>   OneCore `MSTTS_V110_zhCN_HuihuiM`，驱动 45 个 UIA 后代，并同时录制
>   默认 Realtek 扬声器的 WASAPI 回环（118 s，peak≈0.973，RMS≈0.047，
>   `non_silent=True`）。Whisper `large-v3-turbo` 从真实音频中识别出
>   标题、保存按钮、`已保存 1 次`、复选框选中态、开关、滑杆 `0.50→0.75→0.80`、
>   数值框 `42→43→44`、备注、组合框、表格、树视图与树节点「配置→网络」。
>   复跑：`powershell -NoProfile -File scripts/nvda-a11y-audio-smoke.ps1 -Asr`。
>   证据：[`evidence/cross-platform/a11y-nvda-audio-windows-2026-12-01.log`](evidence/cross-platform/a11y-nvda-audio-windows-2026-12-01.log)。
> - 本轮同时修复：根 `panel` 仅对 UIA 根导出为 `window`（焦点后树不再消失）、
>   可聚焦节点补 `focus` 动作、Checkbox/Switch 响应读屏器 `Click`、
>   RadioGroup 导出可逐项选择的虚拟 `radio`、`TextLabel` 支持 `LiveRegion`
>   （演示状态行使用 `Polite`）。
>
> **局限必须写清**：扬声器回环 + ASR 证明“机器确实从音频里听到了这些词”，
> **仍不等于人耳对重音、停顿、语音自然度的主观判断**。本轮不声称人耳主观通过。
> 另有两处浏览模式边界：静态列表容器 `待办事项` 不是键盘焦点目标，UIA 树有
> `List` + 3 个项名，但本轮音频不声称完成浏览模式逐项朗读；初始告警
> `这是一个告警` 在窗口首次出现时 NVDA 未自动播报，UIA 树中有名字与 assertive
> 语义，状态行的 polite live region（`已保存 1 次`）已被真实音频确认。
>
> **2026-11-28 更新：清单里"机器可核对"的部分已用 UIAutomationClient 自动跑过一遍。**
> 读屏器读的就是 UIA 树，所以"它要念什么"不必靠人耳 —— 取证见
> [`evidence/cross-platform/a11y-uia-windows-2026-11-28.log`](evidence/cross-platform/a11y-uia-windows-2026-11-28.log)。
> 那次运行抓到 **6 个真缺陷**（角色报成按钮/分组、名字里念出内部 id、按钮 value 泄漏命令名、
> 列表与告警不在树里、输入框只有内容没名字、窗口无名字），以及第 7 个"空闲后读屏器读到空树"
> —— 全部已修，见 [STATUS.md](STATUS.md)「续十」。
>
> **实机播报已补测**：2026-12-01 18:19 已用真实 NVDA + 默认扬声器回环 +
> Whisper ASR 验证交互控件的实际音频（详见下方「实机 NVDA 音频回环验收」）。
> 仍不声称人耳对重音、停顿与语音自然度的主观判断。
>
> 告警的 **assertive 主动播报**已经能在代码层钉住了：`accesskit_windows` 发
> `UIA_LiveRegionChanged` 的条件是 `name().is_some() && live() != Live::Off`，
> 现在有测试同时断言"名字非空 + live=Assertive"（`a11y_semantics`
> 的 `live_regions_carry_both_a_name_and_a_live_setting`）。
> （`.NET` 的 `AutomationElement.LiveSettingProperty` 在当前版本是 null，
> 所以这条没能从 UIA 侧读到 —— 记录在此，不要以为 dump 里没有就是没实现。）
>
> ## 怎么复跑机器验收（一条命令）
>
> ```powershell
> powershell -NoProfile -File scripts/dump-a11y-uia.ps1 -OutFile docs/evidence/cross-platform/a11y-uia-<日期>.log
> ```
>
> 它会**带 `a11y feature` 重建示例**、启动、dump 整棵 UIA 树、关窗、写日志。
> 为什么要重建：`a11y_demo.exe` 与所有 `--all-targets` 构建共用，
> 一次不带 feature 的 `cargo test/clippy` 就会把它覆盖成"没有无障碍桥"的版本
> （现象：窗口能开，但 UIA 里 `DESCENDANTS=0`）——本轮踩过这个坑。
>
> 发布就绪检查会同时扫描 `docs/evidence` 与
> `docs/evidence/cross-platform` 下的 `a11y-*.log`，并按内容识别 UIA 树、
> UIA 动作 smoke、原生 A11Y smoke 与 AT-SPI 树。NVDA 专用日志和
> `A11Y SMOKE: SKIP` 不会被当作机器树证据。
>
> ## 机器验收结果（2026-11-28，`a11y_demo`）
>
> | 项 | 期望 | 实测 | 结论 |
> |---|---|---|---|
> | 窗口 | 名称 = 标题 | `name=[Y901 无障碍验收]` | PASS |
> | 标题 | 文本 | `Text name=[Y901 无障碍验收]` | PASS |
> | 按钮 | Button + 名称 | `Button name=[保存（Ctrl+S）] invoke` | PASS |
> | 复选框 | CheckBox + 勾选态 | `CheckBox name=[启用同步] toggle=Off` | PASS |
> | 开关 | Toggle + 开/关 | `Button name=[启用同步] toggle=On`（UIA 无 switch 类型，这是 Windows 惯例） | PASS |
> | 滑杆 | Slider + 值 + 范围 | `Slider name=[音量] value=0.50 min=0 max=1` | PASS |
> | 数值输入 | Edit + 名字 + 值 + 范围 | `Edit name=[重试次数] value=42 min=0 max=100` | PASS |
> | 文本框 | Edit + 名字 + 内容 | `Edit name=[备注] value=[可编辑文本]` | PASS |
> | 列表 | List + 项数 + 逐项 | `List name=[list(3)]` + 列表项 1/2/3 | PASS |
> | 告警 | 名字 = 标题 | `Text name=[这是一个告警]` | PASS（树；初始自动播报时序见实机音频节） |
> | 状态行 | 文本 | `Text name=[尚未保存]` | PASS |
> | 无未命名控件 | — | 21 个元素全部有名字 | PASS |
> | 不念内部 id | — | `switch switch-ctl` 这类已消除 | PASS |
>
> ## 欠账（2026-11-28 已清）
>
> 上一版记的 13 个组件（`badge`/`combo_box`/`context_menu`/`empty_state`/`error_state`/
> `image`/`menu_bar`/`popover`/`progress`/`radio`/`skeleton`/`spinner`/`tree_view`）
> 加上 `table`/`list_view`/`list`/`combobox list`，**全部**改成了
> "有 `.label(..)` 用 label、没有就留空" —— 没有任何组件的名字里再出现内部 id。
> 复验日志：[`a11y-uia-windows-2026-11-28-labels.log`](evidence/cross-platform/a11y-uia-windows-2026-11-28-labels.log)
> （21 个 UIA 元素，无一含 id）。
>
> 约定：装饰性组件（`Skeleton`、`Popover` 锚点）**刻意不提供** `.label()` ——
> 给它们名字只会让读屏器念一堆没有信息的节点。

## 实机 NVDA 音频回环验收（2026-12-01）

这不是“看 `speech.speak` 日志猜”，而是同时满足三件事：

1. 真实 `nvda.exe` 进程在运行；
2. 通过 UIA 对它消费的同一棵树执行焦点、Invoke、Toggle、RangeValue、
   方向键与 Tab；
3. 默认扬声器端点录到非静音音频，并由本地 Whisper 转成可搜索文本。

复跑命令：

```powershell
python -m pip install soundcard faster-whisper
powershell -NoProfile -File scripts/nvda-a11y-audio-smoke.ps1 -Asr
```

脚本启动前会检查真实交互桌面。锁屏或安全桌面下会先清理同名旧 PASS/WAV/ASR
证据，再快速输出带 provenance 的 `SKIP[ENV]` 并退出 0；这不是读屏通过，
必须先解锁桌面再复跑。

脚本会把证据写到
`docs/evidence/cross-platform/a11y-nvda-audio-<日期>.log`，WAV 留在
`target/nvda-a11y-audio-smoke.wav`（不提交，避免把十几 MB 音频塞进仓库）。
发布级 readiness 会读取日志里的 `wav=` 路径并核对实际文件 SHA-256；只在日志
里写哈希、WAV 缺失或内容不符都不会通过。

| # | 实测（NVDA 的真实 speech/音频） | 结论 |
|---|---|---|
| 1 | 标题「Y901 无障碍验收」，角色「窗口」 | PASS |
| 2 | 「保存（Ctrl+S）」「按钮」 | PASS |
| 3 | 「启用同步」「复选框」「未选中」→「已选中」 | PASS |
| 4 | 「启用同步」「切换按钮」「on/已按下」→「off/未按下」 | PASS |
| 5 | 「音量」「滑块」「0.50」→「0.75」→方向键「0.80」 | PASS |
| 6 | 「重试次数」「编辑框」「42」→「43」→上键「44」 | PASS |
| 7 | 「备注」「编辑框」「可编辑文本」，键入 `A` 有回显 | PASS |
| 8 | UIA 有「待办事项」List + 列表项 1/2/3；容器不可键盘聚焦 | PARTIAL（机器树 PASS，浏览模式音频未纳入） |
| 9 | UIA 有「这是一个告警」；窗口首次出现未自动播报 | PARTIAL（树 PASS，初始 assertive 播报时序未纳入） |
| 10 | 保存后状态行「已保存 1 次」（polite live region） | PASS |
| 11–13 | 保存、复选框、开关的真实 UIA 动作均产生状态变化 | PASS |
| 14–15 | 滑杆 `→`、数值框 `↑` 都由真实窗口消息驱动并播报新值 | PASS |
| 16 | 文本框键入 `A` 后 NVDA 有输入回显 | PASS |
| 17 | Tab 顺序：复选框 → 开关 → 滑杆 → 数值框 → 备注 → 组合框 → 表格 → 树 → 保存 | PASS |
| 18–19 | 未听到「未命名按钮」「未知」或内部 id | PASS |
| 20 | 原生 Windows 窗口无 canvas 焦点场景 | 不适用 |

`PARTIAL` 不是“假装 PASS”：第 8 项需要读屏器浏览模式逐项朗读，第 9 项需要
观察后续 live region 更新；当前证据只覆盖 UIA 树存在性与同轮其他 live region
（状态行）。真人主观听感（重音、停顿、自然度）仍不在机器证据范围内。

音频与转写的本轮数字：48 kHz / 双声道 / 118 s / peak≈0.973 / RMS≈0.047；
Whisper `large-v3-turbo` 在 CUDA/float16 下识别为中文（probability=1）。
WAV 的 SHA-256 与完整 speech 过滤行见证据日志。

## Web 真实 NVDA 机器语音验收（2026-12-06）

这一节验证的是“真实 NVDA 是否对真实 Chrome 中被聚焦的 Y901 Web 控件产生语音
事件”，不是只读 AXTree 的静态投影。

复跑：

```powershell
powershell -NoProfile -File scripts/nvda-web-smoke.ps1
```

前置：

- `www/pkg-a11y` 已由 `scripts/web-build.ps1 -A11y -DevTools` 生成
  （`textarea.html` 的自动化探针需要 `devtools`）；
- 本机安装 NVDA 与 Chrome（脚本也接受 Edge）；
- 允许短暂打开一个可见 Chrome 窗口；测试结束会关闭仅使用专用 profile 的进程；
- 脚本要求 NVDA debug 日志出现 `NVDA initialized`，并把 Chrome 强制带到前台。

脚本用现有 `scripts/web-cdp-probe.mjs textarea` 完成以下驱动，同时读取真实
NVDA `speech.speak` 日志：

| # | 驱动 | 要求出现在 NVDA 语音事件中的内容 | 实测 |
|---|---|---|---|
| 1 | 聚焦多行 `TextArea`（“备注”） | “备注”“编辑框”“多行”“当前值：…”与正文尾部 | PASS |
| 2 | 切到单行目标并输入 `tail` | “切换目标”“编辑框”“当前值：tail” | PASS |
| 3 | 切回多行目标并全选替换为 `替换\n完成` | “备注”“编辑框”“多行”“替换 完成”“已选择” | PASS |

证据日志还保留了 CDP 结果：隐藏 `#y901-ime-multiline` 的初值与替换后值、
`multiline=true`、`focused=true`，以及 `#y901-ime` ↔
`#y901-ime-multiline` 的往返和选区。

### 可编辑镜像双断言（2026-12-07）

镜像路径使用独立实验产物，默认关闭：

```powershell
powershell -NoProfile -File scripts/nvda-web-smoke.ps1 -Mirror
```

脚本自动选择 `www/pkg-a11y-editable`、`textarea-editable.html` 与独立 Chrome
profile，驱动并断言：

| # | 驱动 | 机器断言 | 实测 |
|---|---|---|---|
| 1 | 聚焦“备注”多行镜像，`Ctrl+End` 后键入 `nvda` 与 `镜` | widget、镜像 DOM、Chrome AX value 三方均等于 `第一行\n第二行nvda镜` | PASS |
| 2 | 隐藏 `<input>` / `<textarea>` 代理 | 两者均 `aria-hidden=true`，AX 焦点不在代理 | PASS |
| 3 | Chrome UIA 查找 `ControlType.Edit` / 名称“备注”并 `SetFocus()` | `found=true`、`focused=true` | PASS |
| 4 | NVDA `speech.speak` | 出现“备注”“编辑框”“多行”和键入后的“镜” | PASS |
| 5 | 只读 CDP `nvda-editable-read` | 焦点建立后 widget、镜像 DOM、AX value 仍一致，末行 `NVDA_WEB_MIRROR_SMOKE_OK` | PASS |

同日默认代理路径复跑：CDP `textarea` 探针后用 UIA `BoundingRectangle` 对
“备注”执行真实鼠标点击，把 OS 焦点从 Chrome 工具栏送进网页内容；真实
`NVDA+Tab` 读回“备注 / 编辑框 / 多行 / 当前值：替换 完成”（尾段
`替换\n`），末行 `NVDA_WEB_SMOKE_OK`。

**边界**：CDP 合成键入本身未稳定产生逐字 speech；镜像播报证据来自键入后
UIA 真实焦点读回。这里不是 OS 输入法候选窗、Safari/macOS、人耳重音/停顿
自然度或真人读屏器走查。

**不能据此声称**：

- 人耳主观听感通过；
- Safari / macOS / VoiceOver 通过；
- 真实 OS 输入法候选窗已验收；
- 可编辑 ARIA 镜像已进入默认发布路径。默认可编辑焦点面仍是隐藏原生
  `<input>` / `<textarea>` 代理，默认 ARIA 镜像仍是只读结构；只有显式
  `web-editable-mirror` feature 下的单个非敏感单行 `TextInput` 或多行
  `TextArea` 已通过 Chrome CDP（含双实例所有权隔离与销毁恢复），Firefox
  159 / WebKit 27.2 也通过单行/多行 DOM 编辑阶段；真实 NVDA 镜像机器双断言
  已通过，真实 Chrome 镜像剪贴板与框架撤销/重做也已通过，但跨引擎真实 IME
  composition、跨引擎真实剪贴板、Safari/macOS 与真人读屏器走查未验。

# 无障碍手工验收清单（10 分钟）

> 目的：验证 **读屏器真的能读到并操作** Y901 的界面。
> Windows 已补“真实 NVDA + 默认扬声器回环 + ASR”的自动验收（见上一节）；
> 这里保留手工清单，用于 Linux Orca、第 8/9 项浏览模式边界和人耳主观听感。

## 0. 前置

代码里已有：语义树（`Widget::semantics`）→ AccessKit 映射（`y901-a11y`）→
平台适配（Windows UIA / Linux AT-SPI）。**默认构建不启用**桥接，必须显式开 feature：

```bash
cargo run -p y901-shell --features a11y --example a11y_demo
```

| 平台 | 适配器 | 读屏器 |
|---|---|---|
| Windows 10/11 | `accesskit_windows`（UIA） | 讲述人：`Win + Ctrl + Enter` |
| Linux / X11 | `accesskit_unix`（AT-SPI over D-Bus） | Orca：`orca` 或桌面设置里开启 |
| 浏览器（wasm） | 隐藏 DOM 的 ARIA 镜像 + 隐藏 IME 代理；实验 `web-editable-mirror` | 任意浏览器读屏器（**AXTree、真实 NVDA 默认代理与实验镜像机器语音均已验；真人走查与人耳主观听觉未纳入本清单**，见 §5） |

启动后应看到标题「Y901 无障碍验收」与若干带标签的控件。
**控制台会打印一行**说明桥是否启用：没看到 `UIA 桥已启用` / `AT-SPI 桥已启用`
就说明忘了 `--features a11y`。

## 1. 必验项（逐条打勾）

用读屏器的"浏览/扫描"模式逐项走过，核对**念出来的内容**：

| # | 控件 | 期望播报 | 通过 |
|---|---|---|---|
| 1 | 标题 | 「Y901 无障碍验收」，角色是文本/标题 | ☐ |
| 2 | 保存按钮 | 角色「按钮」+ 名称「保存（Ctrl+S）」 | ☐ |
| 3 | 复选框 | 「复选框」+「启用同步」+ **未勾选** | ☐ |
| 4 | 开关 | 「开关」+ **开**（初值是开） | ☐ |
| 5 | 滑杆 | 「滑杆」+ 当前值（0.5 附近）+ 最小/最大（0/1） | ☐ |
| 6 | 数值输入 | 「数值输入」+ 值 42 + 范围 0–100 | ☐ |
| 7 | 文本框 | 「文本框」+ 内容「可编辑文本」 | ☐ |
| 8 | 列表 | 「列表」+ 项数，逐项念出「列表项 1/2/3」 | ☐ |
| 9 | 告警 | 「告警」+ 标题「这是一个告警」+ 描述；应为**主动播报**（assertive） | ☐ |
| 10 | 状态行 | 初始「尚未保存」 | ☐ |

## 2. 交互项（验证状态变化会被重新播报）

| # | 操作 | 期望 | 通过 |
|---|---|---|---|
| 11 | 用读屏器**激活**保存按钮（讲述人：`Caps+Space`；Orca：`Space`） | 状态行变为「已保存 1 次」，读屏器应播报该变化（polite 实时区域） | ☐ |
| 12 | 勾选复选框（聚焦后按 `Space`） | 再聚焦时应念 **已勾选**（`aria-checked` 由 false → true） | ☐ |
| 13 | 切换开关 | 再聚焦时应念 **关** | ☐ |
| 14 | 滑杆聚焦后按 `→` / `←` | 值变化且被念出新值 | ☐ |
| 15 | 数值输入聚焦后按 `↑` / `↓` | 42 → 43 / 41，且念出新值 | ☐ |
| 16 | 文本框里输入字符 | 字符进入正文（不是被读屏器吞掉） | ☐ |
| 17 | 用 Tab 走一圈 | 焦点顺序：按钮 → 复选框 → 开关 → 滑杆 → 数值 → 文本框，**不跳、不丢** | ☐ |
| 17b | （列表场景）用读屏器删掉中间一行，再点"删除" | 删掉的是**你指的那一行**，不是邻居 | ☐ |

> 17b 的意义：`NodeId` 在 2026-11-27 之前是"前序遍历序号"，删掉一行会让后面的控件 id
> 整体前移，而读屏器动作是**异步**到达的 → 点"删除"会删到邻居。现在 `NodeId` 是
> `NodeInfo.id` 的稳定哈希，已删除节点的动作会被**丢弃**（而不是错误派发）。
> 自动化测试覆盖"id 查得对"，但"讲述人念的是哪一行"只能人工看。

## 3. 反例（不该发生的事）

| # | 情况 | 期望 | 通过 |
|---|---|---|---|
| 18 | 读屏器念出「未命名按钮」「未知」 | **不该出现**（出现说明某个控件没给 label） | ☐ |
| 19 | 读屏器念组件内部实现的 id（如 `save-btn`） | **不该**被当作名称念出来 | ☐ |
| 20 | 焦点落在 canvas 上但读屏器无任何反馈 | **不该**（说明镜像/桥没生效） | ☐ |

## 4. 记录结果

把结果填进下表（按版本存档，便于回归对比）：

| 字段 | 内容 |
|---|---|
| 日期 | 2026-12-01 18:19 |
| 平台 / 发行版 | Windows 11 25H2 AMD64 |
| 读屏器与版本 | NVDA 2026.2 + OneCore `MSTTS_V110_zhCN_HuihuiM` |
| Y901 版本 / commit | `0.7.0` 工作区（未提交） |
| 通过项 / 总数 | 17 PASS / 2 PARTIAL / 1 不适用（共 20） |
| 失败项与现象 | #8 静态列表容器不可聚焦：UIA 树有 List+3 项，本轮未录浏览模式逐项朗读；#9 初始告警未自动播报：树有名字，后续 assertive 更新时序未纳入；#20 原生窗口无 canvas，不适用 |
| 备注（字体/缩放/多显示器） | 默认 Realtek 扬声器；WAV/ASR 见 `a11y-nvda-audio-windows-2026-12-01.log` |

失败项请按「控件 → 期望 → 实际」写成 issue，并附上 `--features a11y` 的启动日志。

## 5. 明确不在本清单内（已知边界）

- **浏览器 ARIA 镜像**：`scripts/web-smoke.ps1` 已在真实无头 Chrome 中验证隐藏 DOM 与
  `Accessibility.getFullAXTree` 的角色/名字/值、稳定 DOM id、
  `aria-activedescendant`、IME 桥上的单行/多行非敏感全文/选区代理和默认只读焦点代理
  （`www/a11y.html`）。
  实测表格活动后代是 `idref` 关系，目标 `y901-a11y-history_u23_r0c0` 为 `cell`；
  真实点击“保存”后 AX 焦点为 `button/保存`，描述含“按钮”。
  Dock 分隔条由 `www/a11y-dock.html` + `scripts/web-smoke.ps1` 第 13b 步覆盖：
  三条 `separator` 进入 AXTree，默认激活后 Dock 持焦且活动后代指向对应分隔条，
  方向键调整后 DOM 数值与焦点代理同步；Chrome AX 对 `separator` 不导出数值范围，
  当前值由焦点代理播报。
  `SplitView` 由 `www/a11y-split.html` + 第 13c 步覆盖：单个 `separator`
  带垂直方向与 0..1 比例，默认激活后分隔条自身持焦，焦点代理播报
  `分隔条；垂直；当前值：0.28`；`ArrowRight` 一次调整 2% 后 DOM
  `aria-valuenow`/`aria-valuetext`、Chrome AX 与代理描述同步为 `0.30`。
  `Slider` 由 `www/a11y-slider.html` + 第 13d 步覆盖：滑杆以 `slider`、
  `horizontal`、0..1 范围进入 AXTree，默认激活后滑杆自身持焦，焦点代理
  播报 `滑块；水平；当前值：0.40`；`ArrowRight` 一次 5% 步进后 DOM
  `aria-valuenow`、Chrome AX 与代理描述同步为 `0.45`。
  `Checkbox` / `Switch` / `RadioGroup` 由 `www/a11y-toggles.html` + 第 13e 步
  覆盖：复选框与开关导出 `checkbox` / `switch` 与 `aria-checked`，默认激活
  后焦点归控件，焦点代理分别播报 `复选框；已勾选`、`开关；已打开`，
  不再重复 `true` / `on`；单选组以 `radiogroup` + 3 个 `radio` 进入 AXTree，
  虚拟子项 `click` 映射为 `select(index)`，焦点归组且 `aria-activedescendant`
  指向新选中项，代理播报 `单选按钮组；当前单选按钮：每日构建`，Chrome AX 的
  checked 状态同步从 `false` 变为 `true`。
  复合容器的虚拟动作也统一请求父控件焦点：Tabs 页签、ListView 行、TreeView
  项、Table 行/单元格/可排序列头、Accordion 头部与 DatePicker 展开/收起，
  都与鼠标路径一样把焦点交回控件；Slider / SplitView / NumberInput 的
  `step` / `set_value`、ComboBox 的 `collapse` 与 Dock 虚拟分隔条步进/设值
  同样归焦。Accordion 在目标展开态未变化时仍移动活动头部并归焦，Web 焦点
  代理对活动 button 播报 `已展开` / `已折叠`。`www/a11y-composite-focus.html`
  + 第 13f 步提供专用真实浏览器证据：Tabs 页签、TreeView 项、ListView 行、
  Table 单元格与可排序列头、Accordion 头部依次默认激活后，父控件获得框架
  焦点标记；真实 DOM 焦点仍在隐藏 `y901-ime`，活动后代、焦点代理与 Chrome
  AXTree 同步。`a11y-composite-focus` CDP 模式在点击列头前先把焦点移到 Tabs，
  证明表格确实重新接管焦点；禁用节测试同样先移焦，确认它不动作、不抢焦。
  widget 单测锁定可排序虚拟列头必须同时声明 `click` 与 `sort_column`，13f
  则锁定真实浏览器默认激活会进入排序动作。
  `DatePicker` 由 `www/a11y-date-picker.html` + 第 13g 步覆盖：固定
  `2026-12-13`、范围 `2026-12-01..2027-01-15` 和禁用 `locked-date`。真实
  Chrome 中默认激活展开唯一 `grid`，包含 7 个星期 `columnheader`；活动日期
  格同步到焦点代理 `网格；当前单元格：…` 和 Chrome AX 活动后代。方向键从
  13 日到 14 日、PageDown 保留日号到 `2027-01-14`、越界 `2027-01-16` 的
  `aria-disabled` 激活不改变弹层/焦点/当前值、PageUp 回到 `2026-12-14`；
  选择 `2026-12-20` 后弹层关闭并把焦点交还 combobox，再次默认激活收起，
  禁用控件点击为 no-op。combobox 始终暴露 `aria-haspopup="grid"`；展开时
  `aria-controls` 指向同树真实存在的 `due-calendar`，收起后目标不在快照中，
  因而不输出悬空引用。日期格在 DOM 与 Chrome AX 中都是 `gridcell`，探针按
  真实角色断言。上/下月按钮也通过 `grid > row > gridcell > button` 虚拟节点
  导出，读屏器可见“上个月”“下个月”；默认激活翻译为内部换月动作，只移动
  活动日期、不提交值，到达最小/最大日期边界时对应按钮报禁用。真实 Chrome
  已验证两个按钮的 DOM / AX 角色、月份切换、焦点保留和当前值不变。
  `ComboBox` 固定暴露 `has_popup=Listbox`，展开时控制自己的 `listbox`；
  `MenuBar` 的每个虚拟 `menuitem` 固定暴露 `has_popup=Menu`，仅打开的菜单项
  声明对应 `menu` 目标。两者收起/切换后都不保留悬空引用。严格 smoke 末行
  **`WEB SMOKE: PASS`**，证据
  `target\hidden-runs\20261213-170849-463-web-smoke-context-controls.out.log`。
  第十步还验证 `Tab` / `Shift+Tab` 在框架内遍历
  `user-in → pass-in → port-in → secret-note → port-in`：每步真实
  `activeElement` 都是 `y901-ime`，ARIA 镜像只有唯一焦点，IME 代理与 Chrome AX
  焦点同步；普通单行端口字段的隐藏 IME / AX value 都是 `8080`；B2 在专用
  `textarea.html` 中验证非敏感多行 `TextArea` 的隐藏 `<textarea>` 全文/选区、
  组字、换行与全选替换，代理值等于控件文本；该页还通过 `DOM.describeNode` 的
  `backendNodeId` 读取 `Accessibility.getPartialAXTree`，断言多行代理为
  `textbox`、名字“备注”、`value` 等于当前正文、`multiline=true`、
  `focused=true` 且未被 AX 忽略。密码与多行敏感字段的 AX value 仍为空，
  单/多行敏感值的泄漏计数为 0。它证明机器可读的键盘路径，**不能替代**
  真人读屏器对播报内容与顺序的判断。证据
  [`web-smoke-2026-12-06-ime-b2-axtree.log`](evidence/cross-platform/web-smoke-2026-12-06-ime-b2-axtree.log)。
  第十一步把 Tab 延伸到表格，验证 `ArrowRight / ArrowDown / Home / End` 的活动格
  序列 `r0c0 → r0c1 → r1c1 → r0c1 → r2c1`：IME 代理报告
  “表格；当前单元格：…”，Chrome AX `activedescendant` 指向对应 `cell`，
  浏览器真实焦点仍留在 `y901-ime`。
  第十二步在 `collections.html` 验证 TreeView / ListView：树的方向键、展开/折叠、
  `Home/End` 与列表的 `↑/↓/Home/End` 都移动真实活动项；可访问项名、
  `posinset/setsize`、IME 代理摘要与 Chrome AX `activedescendant` 同步，
  目标角色分别为 `treeitem` / `listitem`。
  第十三步在 `tabs.html` 验证标签栏：隐藏镜像为 `tablist` + 3 个 `tab`，
  `→/←` 循环、`Home/End` 跳转后活动页签 id、文本、IME 代理
  “标签栏；当前标签页：…”与 Chrome AX `activedescendant` 同步；标签栏还有
  显式可访问名称“工作区视图”。
  第十四步在 `composites.html` 验证 ComboBox / MenuBar：ComboBox 的
  `combobox` / `listbox` / `option` 角色、方向键高亮与 Enter 确认后值回写；
  MenuBar 的 `menubar` / `menu` / `menuitem` 角色、左右移动、Enter 打开与提交。
  每步断言真实焦点（弹层打开时进入浮层，关闭后回到触发器）、IME 代理摘要、
  隐藏 ARIA 镜像活动后代与 Chrome AX `activedescendant` 目标存在且角色正确。
  第十五步在 `overlays.html` 验证 ContextMenu / Dialog：右键菜单打开后可
  `↑/↓` 移动、`Enter` 提交、`Esc` 关闭；Dialog 打开时焦点进入对话框，
  `aria-modal=true`，隐藏镜像把主按钮暴露为虚拟 `button` 并以
  `aria-activedescendant` 指向“确定”，方向键切换“取消/确定”，
  Tab 不能逃出模态框，外部点击不误关，`Esc` 关闭后焦点回到触发按钮，
  Enter 提交后 Host 收到 `overlays.dialog.ok`。每步核对 IME 代理描述与
  Chrome AX 的 modal / activedescendant 目标角色和名字。ContextMenu 宿主在
  菜单项非空时固定暴露 `aria-haspopup="menu"`；打开后 `aria-controls` 指向
  真实菜单节点，`Enter` 提交或 `Esc` 关闭后立即清空。真实 Chrome 的初始、
  打开、提交关闭、重新打开与 `Esc` 关闭五步均确认该关系。
  0.13 M4 的 `CommandPalette` 另在 `examples/workbench` Web 页验收：
  dialog 直接子节点只有虚拟 `textbox` 查询框与 `listbox`，`option` 嵌在
  listbox 下，`aria-activedescendant` 由 listbox 承载；真实 Chrome DOM 断言
  `directOptions=0`、`listboxOptions=4`，证据
  [`workbench-web-smoke-2026-12-08-palette-aria.log`](evidence/cross-platform/workbench-web-smoke-2026-12-08-palette-aria.log)。
  这补上了 Web 集合、标签、复合控件与浮层的机器证据；
  另外 `scripts/nvda-web-smoke.ps1` 已让真实 NVDA 2026.2 对真实非 headless
  Chrome 中的多行代理产生语音事件（`NVDA_WEB_SMOKE_OK`），覆盖“备注 / 编辑框 /
  多行 / 当前值 / 切换目标 / 替换完成”等播报，证据
  [`a11y-nvda-web-2026-12-06.log`](evidence/cross-platform/a11y-nvda-web-2026-12-06.log)。
  M5-A 已让 textbox 镜像声明 `aria-readonly="false"`、多行节点声明
  `aria-multiline="true"`；真实 Chrome AXTree 断言镜像为 `textbox`、
  `multiline=true`、`readonly=false`、`focused=false`，真实焦点仍在隐藏
  `#y901-ime-multiline`。这是默认路径的可编辑**语义**，不是 `contenteditable`
  镜像。显式 `web-editable-mirror` 另行通过真实 Chrome CDP 验证了单个非敏感
  单行 `TextInput` 或多行 `TextArea` 的
  `contenteditable="plaintext-only"`、ASCII/Backspace/Unicode/真实
  composition/全选替换、单行 Enter 禁换行、多行 Enter 单换行、合法 U+200B
  保留、敏感值零泄漏、DOM 篡改恢复、真实外部 `Ctrl+V` 单次插入与框架
  `Ctrl+Z` / `Ctrl+Y` 撤销/重做；剪贴板入口把 CRLF / CR / U+2028 / U+2029
  统一为 LF。双实例页还验证了唯一镜像焦点、owner/文本隔离、right 销毁后 left
  重新进入并继续输入；证据
  [`web-smoke-2026-12-07-editable-mirror.log`](evidence/cross-platform/web-smoke-2026-12-07-editable-mirror.log)、
  [`web-smoke-2026-12-07-editable-clipboard-undo.log`](evidence/cross-platform/web-smoke-2026-12-07-editable-clipboard-undo.log)、
  [`web-smoke-2026-12-07-default-clipboard-normalize.log`](evidence/cross-platform/web-smoke-2026-12-07-default-clipboard-normalize.log)、
  [`web-smoke-2026-12-07-editable-textarea.log`](evidence/cross-platform/web-smoke-2026-12-07-editable-textarea.log)、
  [`web-smoke-2026-12-07-full-textarea.log`](evidence/cross-platform/web-smoke-2026-12-07-full-textarea.log)。
  Firefox 159 / WebKit 27.2 的单/双实例与多行 DOM 编辑阶段也已 PASS
  （ASCII、Backspace、Unicode `insertText`、Enter 拒绝/多行单换行、全选替换、
  密码回退、dispose 与 owner/文本隔离）；Playwright 无跨引擎真实 IME
  composition 原语，该子项 SKIP，真实组字仍由 Chrome/CDP 覆盖。证据
  [`web-cross-browser-2026-12-07-editable-textarea.log`](evidence/cross-platform/web-cross-browser-2026-12-07-editable-textarea.log)。
  Chrome 会把镜像 `div role=textbox` 的 AX value 换行折叠成空格，完整多行正文
  仍以原生 `<textarea>` 代理为准。证据
  [`web-smoke-2026-12-06-mirror-editable-semantics.log`](evidence/cross-platform/web-smoke-2026-12-06-mirror-editable-semantics.log)。
  完整角色替换、跨引擎真实 IME composition、跨引擎真实剪贴板与真实 OS 窗口外
  浮层仍未做；
  Web 仍属 Tier 3，人耳主观听感、Safari/macOS 与真实 OS 输入法候选窗未纳入本清单；
- **焦点代理边界**：默认路径真实焦点始终是隐藏 IME 代理：单行 `<input id="y901-ime">`，
  多行 `<textarea id="y901-ime-multiline">`。显式 `web-editable-mirror` 会把
  一个合格非敏感单行/多行控件的焦点交给 `contenteditable` 镜像，此时两个
  原生代理都被隐藏并清空；密码与不兼容焦点仍走原生代理。代理只同步当前 Y901 控件的
  `aria-label` / `aria-description`，**不写原生 value、不改原生 role、不额外
  `element.focus()`**；canvas 与隐藏镜像仍不抢焦点。Web IME B1/B2 另行维护
  非敏感 `TextInput` / `TextArea` 的全文与选区，因此这类字段的原生 AX value
  等于控件文本；敏感与非文本焦点仍保持空 value。Firefox/WebKit 的单行/多行
  DOM 编辑已验；完整角色替换与跨引擎真实 IME composition 未做；
- **敏感值出口**：`sensitive=true` 的 textbox 在 ARIA 镜像里只写“敏感内容已隐藏”，
  范围型角色不输出 `aria-valuenow`；焦点代理不读取敏感节点的 text / 数值属性。
  `www/a11y.html` 用真实单行密码 `hunter2` 与多行
  `TextArea::password(true)` 的已知明文验证隐藏 DOM 泄漏计数 0，AX 镜像值、
  AX 焦点值与焦点描述均只出现占位文本；`TextArea` 的像素、IME 预编辑、
  `value` / `state("text")` 与命中排版由 6 条控件测试覆盖；
- **文本光标位置**：ARIA 语义镜像仍不暴露真实光标，输入框只暴露当前值
  （textbox 用文本内容，范围型角色才用 `aria-valuenow` / `aria-valuetext`）；
  B1/B2 的隐藏 IME DOM 选区是原生输入法接线；实验可编辑镜像使用 DOM Range
  维护镜像内选区，但尚未把该选区映射成 ARIA 光标语义；
- **live region 播报调度**：交给读屏器读 `aria-live`，我们不主动控制播报时机；
- **Windows `active_descendant`**：`accesskit_windows 0.35` 尚未映射该属性。
  Y901 在表格容器的 `description` 中追加“当前单元格：第 N 行，第 M 列”，
  AccessKit Windows 会把它映射成 `UIA_FullDescription` 并在变化时发
  `PropertyChanged`。这只是位置摘要兜底，不等于真正的 UIA active-descendant；
  单元格内容仍由读屏器按表格子节点读取。NVDA 是否主动播报该属性的变化
  仍需人耳确认；
- **复杂文本**：读屏器念的是**逻辑字符**（正确），但屏幕上是 shaping 后的字形，
  两者对不上属正常（与其它 GUI 框架一致）。

## 6. 如果发现失败，先查这三处

1. **忘了 feature**：控制台没有「桥已启用」那行 → 加 `--features a11y`；
2. **控件没 label**：`Widget::semantics()` 里 `label` 为空 → 映射层不会凭空造名字
   （这是刻意的，避免"看起来通过但不可用"）；
3. **树没推出去**：Windows 上 UIA 桥必须在 `ShowWindow` **之前**挂载
   （`crates/y901-backend-win32/src/window.rs` 的 `create_inner`），
   Linux 上由 `X11Window::render_tree` 每帧推。
## 7. Linux / AT-SPI 的现状（2026-12-01 更新）

桥的**实现是完整的**：`crates/y901-a11y/src/platform/unix_atspi.rs` 用
`accesskit_unix::Adapter` 起 D-Bus 线程，`X11Window` 在 `pump_a11y()` 里每帧推树。

之前的问题在**验收侧**：`scripts/linux-verify.sh` 从来没有用 `--features a11y` 构建过 ——
于是"只在 feature 后 + 只在 unix + 验收脚本又不带"三条路都不经过它，
属于最典型的"代码在、但没人编译"。

当前 `linux-verify.sh` 共 16 步，其中与本验收直接相关的两步是：

```bash
run A11Y_ATSPI       cargo test  -p y901-a11y --features unix-atspi   # 历史口径：59 个单测 + 1 doctest；当前数量以 linux-numbers.txt / 日志为准
run CHECK_X11_A11Y   cargo check -p y901-backend-x11 --features a11y --all-targets
```

这两步证明的是：**树能构造、能推、映射正确、unix 分支能编译**。
2026-12-01 的 Linux 11 步复验是历史口径；其中 `A11Y_ATSPI` 为 59 passed /
0 failed + 1 doctest，不等同于当前 16 步脚本或当前候选的最终计数。
它们**不能**证明 Orca 真的念得对 —— 那需要真实 D-Bus 会话 + 读屏器，仍是人工项
（第 3 节清单里的 Linux 一列）。
## 8. Linux Orca 手工验收：可照着敲的步骤（2026-11-29 补）

`linux-verify.sh` 的 `A11Y_ATSPI` / `CHECK_X11_A11Y` 两步只能证明"能编译、树能构造、映射对"。
**Orca 真的念出来**必须由人在真实桌面会话里做。下面这份清单刻意写成**可直接复制的命令 + 期望输出**，
避免"打开读屏器随便点点"这种无法交接的验收方式。

### 前置（一次性）

```bash
# Ubuntu 22.04+：读屏器 + AT-SPI 查询工具 + D-Bus 会话
sudo apt install -y orca python3-pyatspi at-spi2-core dbus-x11
```

### 步骤 1：确认桥被启用

```bash
cd /path/to/Y901
dbus-run-session -- bash -c '
  # AT-SPI 需要真实会话总线；dbus-run-session 会起一个
  cargo run -p y901-shell --example a11y_demo --features a11y &
  sleep 6
  # 用 pyatspi 把整棵 AT-SPI 树导出来（等价于"读屏器读到什么"）
  python3 - <<PY
import pyatspi, time
d = pyatspi.Registry.getDesktop(0)
for app in d:
    if "y901" not in (app.name or "").lower():
        continue
    def walk(node, depth=0):
        print("  " * depth, node.getRoleName(), repr(node.name),
              "| actions:", [a.name for a in node.queryAction()] if node.queryAction() else [])
        for c in node:
            walk(c, depth + 1)
    walk(app)
PY
'
```

**期望**：控制台出现 `[y901] AT-SPI 桥已启用`；上面的脚本打印出 `list`/`push button`/`text`
等角色，且**名字不是内部 id**（例如 `push button '保存'`，而不是 `push button 'save-btn'`）。

### 步骤 2：真念一遍（人工判断）

```bash
dbus-run-session -- bash -c 'orca --replace & cargo run -p y901-shell --example a11y_demo --features a11y'
```

逐项确认（与第 3 节清单同源，这里只列 Linux 专属的差异）：

| # | 操作 | 期望 Orca 播报 |
|---|---|---|
| 1 | 焦点进入搜索框 | "搜索，可编辑文本" |
| 2 | 输入 `网` | 逐字回显，且状态行播报"筛选：网"（polite 实时区域） |
| 3 | `Tab` 到保存按钮 → `Space` | "保存，按钮" → 状态行播报"已保存 N 次" |
| 4 | `Tab` 到表格 → `↓` | 播报**当前单元格**（Linux/Web 用 `active_descendant`；Windows UIA 0.35 尚未映射，表格容器的 FullDescription 会报“当前单元格：第 N 行，第 M 列”作为兜底） |
| 5 | 打开下拉 → `↓/↑` | 播报选项文本，且能念出"第 N 项，共 M 项" |

### 记录方式

把步骤 1 的输出**整段**存成 `docs/evidence/cross-platform/a11y-atspi-linux-<日期>.log`，
并在下表登记（不登记视为未验）：

| 日期 | 机器 | Orca 版本 | 步骤 1（树） | 步骤 2（播报） | 记录人 |
|---|---|---|---|---|---|
| （待填） | | | ☐ | ☐ | |

> 如实记录：机器能验的部分（树内容、角色、名字）已由脚本与矩阵覆盖；
> **"念得对不对"只有人能判断** —— 这一节存在的意义就是不让它被"测试全绿"掩盖。
