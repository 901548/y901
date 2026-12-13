# 交接文档（HANDOFF）

> **0.14 发布完成（2026-12-14，干净树）**：annotated tag `v0.14.0` 指向
> `9ef3b952`；tag 提交 CI `49120936385` 全绿，Safari/macOS
> run `49120936300/1` 成功；crates.io **12/12** 均为 `0.14.0` 且
> `yanked=false`，docs.rs **12/12** 构建成功，独立 consumer 从 registry
> 编译通过，GitHub Release `v0.14.0` 已验证为非 draft/prerelease。
> Windows 默认全量 **2797 passed / 0 failed / 101 ignored /
> 271 targets**，include-ignored **2898**，inventory **233 binaries /
> 2888 tests**，`numbers.txt` 绑定 `HEAD=fb274a7` / `WORKTREE_DIRTY=0`。
> Linux（Xvfb + llvmpipe）**2715 passed / 0 failed / 48 ignored / 271
> targets**，`scripts/linux-verify.sh` **16/16 步 `EXIT_0`**、
> `SKIP_COUNT=0`，`linux-numbers.txt` 绑定 `HEAD=640e74a0`。
> 严格门禁 `gate.ps1 -Online -WebSmoke -WebPerf -A11ySmoke
> -ReleaseEvidence` 输出 **`GATE OK`**、无 GPU skip；真实 Chrome
> **`WEB SMOKE: PASS`**、Workbench release smoke、Win32 UIA **9/9**、
> enforced Web perf `overall: PASS (enforce=True)`、audit **0
> vulnerabilities**。Firefox 159.0 与 WebKit 27.2 跨浏览器矩阵均
> `releasePass=true`、`skips=[]`；Microsoft Pinyin
> **`WIN32_IME_SMOKE_OK`**、NVDA 2026.2 回环 + ASR
> **`NVDA_AUDIO_SMOKE_OK`**；packaging **12/12**、semver-checks 对
> `v0.13.1` exit 0。证据：[gate](evidence/gate-0.14.0-2026-12-13.log)、
> [跨浏览器](evidence/cross-platform/web-cross-browser-2026-12-13.log)、
> [IME](evidence/cross-platform/win32-ime-result-2026-12-13.json)、
> [NVDA](evidence/cross-platform/a11y-nvda-audio-windows-2026-12-13.log)、
> [Linux](evidence/cross-platform/linux-verify-2026-12-13.log)、
> [publish](evidence/publish-v0.14.0-2026-12-14.log)、
> [registry](evidence/crates-io-v0.14.0-2026-12-14.log)、
> [docs.rs](evidence/docsrs-v0.14.0-2026-12-14.log)、
> [consumer](evidence/downstream-consumer-v0.14.0-2026-12-14.log)、
> [GitHub Release](evidence/github-release-v0.14.0-2026-12-14.log)、
> [CI](evidence/ci-49120936385-2026-12-14.log)、
> [Safari](evidence/cross-platform/safari-web-evidence-v0.14.0-2026-12-14.log)。
> 已知元数据问题：`0.14.0` 包内 README 在发布前冻结，crate 页面仍写
> `0.13.1` 为最新；仓库 README 已修正，后续 patch 版本刷新该快照。
> 物理多显示器、Narrator/Orca/VoiceOver、真实 macOS 人工检查为
> **NOT RUN**。<!-- counts-exempt -->
>
> **ContextMenu Web 弹层关系（2026-12-13，同一候选工作树，NON-RELEASE）**：
> `ContextMenu` 在菜单项非空时固定暴露 `Semantics::has_popup=Menu`，映射为
> `aria-haspopup="menu"` / AccessKit `hasPopup`。它通过 `Menu::watch_open`
> 跟踪真实打开态：菜单挂载时声明 `controls`，提交或 `Esc` 关闭后由 `Menu`
> 析构回写并立即清空，不留下陈旧 `aria-controls`。保留既有 `Role::MENU`，
> 不扩散角色变更。
> `scripts/web-cdp-probe.mjs` 的 overlays 模式新增 `overlay-context` 宿主断言，
> 快照导出 `contextHasPopup` / `contextControls`；严格 `web-smoke.ps1` 在初始、
> 打开、提交关闭、重新打开与 `Esc` 关闭各步都核对 haspopup 和 controls。
> 真实无头 Chrome 12 步全部通过，末行
> **`WEB SMOKE: PASS`**，日志
> `target\hidden-runs\20261213-170849-463-web-smoke-context-controls.out.log`。
> 定向：ContextMenu **12 passed**<!-- counts-exempt -->、
> `y901-widgets --lib` **536 passed / 1 ignored**<!-- counts-exempt -->；完整
> workspace 回归 **2797 passed / 0 failed / 101 ignored / 271 targets**
> <!-- counts-exempt -->，`cargo fmt --check`、`node --check`、PowerShell 解析与
> `git diff --check` 通过；inventory **233 binaries / 2888 tests**
> <!-- counts-exempt -->。仍未 commit / tag / push / publish，0.14.0 仍为候选。
>
> **DatePicker Web 无障碍验收（2026-12-13，同一候选工作树，NON-RELEASE）**：
> 新增 `www/a11y-date-picker.html`、`y901_start_a11y_date_picker()` 与 CDP
> `a11y-date-picker` 模式，并接入严格 `web-smoke.ps1` 第 13g 步。固定
> `due=2026-12-13`、范围 `2026-12-01..2027-01-15`，并有禁用 `locked-date`。
> 真实无头 Chrome 验证 combobox → `grid` 展开、7 个星期 `columnheader`、
> 活动日期格、焦点代理 `网格；当前单元格：…`、`ArrowRight` 到 14 日、
> PageDown 到 `2027-01-14`、越界 `2027-01-16` no-op、PageUp 回
> `2026-12-14`、选择 `2026-12-20` 后关闭并归还焦点、再次默认激活收起，
> 以及禁用控件 no-op。`Semantics` 现在有一等弹层关系字段
> `has_popup: Option<PopupKind>` 与 `controls: Vec<String>`：ARIA / AccessKit
> 分别导出 `aria-haspopup` / `aria-controls` 与 `hasPopup` / `controls`，
> 并且只解析同一棵已暴露树中真实存在的目标。DatePicker combobox 固定报
> `has_popup=Grid`，展开时 `controls=due-calendar`；日期虚拟节点改用正式
> `Role::GRID_CELL`，DOM 与 Chrome AX 都是 `gridcell`。上/下月按钮现以
> `grid > row > gridcell > button` 虚拟节点导出，读屏器可见“上个月”“下个月”，
> 默认激活翻译为内部换月、不提交日期，范围边界报禁用。弹层关系也已推广：
> ComboBox 固定 `has_popup=Listbox` 且展开时控制自身 listbox；MenuBar 的每个
> 虚拟 menuitem 固定 `has_popup=Menu`，只有打开项控制对应 menu。`pkg-a11y`
> 构建导出检查保留 `y901_start_a11y_date_picker()`。定向验证：DatePicker 26、
> `y901-widgets --lib` 534 passed / 1 ignored；严格真实 Chrome smoke 末行
> **`WEB SMOKE: PASS`**，日志
> `target\hidden-runs\20261213-163702-955-web-smoke-popup-relations.out.log`。
> 仍未 commit / tag / push / publish，0.14.0 仍为候选。
>
> **复合控件 Web 激活归焦真实验收（2026-12-13，同一候选工作树，NON-RELEASE）**：
> 新增 `www/a11y-composite-focus.html`、`y901_start_a11y_composite_focus()` 与
> CDP `a11y-composite-focus` 模式，并接入严格 `web-smoke.ps1` 第 13f 步。
> 同一页覆盖 Tabs 页签、TreeView 项、ListView 行、Table 单元格与可排序列头、
> Accordion 头部：隐藏 ARIA 虚拟节点默认激活后父控件持焦，活动后代、焦点代理
> 和 Chrome AXTree 同步；禁用手风琴节不产生动作、不抢焦点。
> 真实浏览器验收同时暴露并修复了 Table 可排序虚拟列头只声明 `sort_column`
> 的问题：现在显式声明 `click`，由 `a11y_virtual_event` 翻译成带列参数的
> `sort_column`，读屏器默认激活才能真正排序。定向验证：`y901-widgets`
> **531 passed / 1 ignored**<!-- counts-exempt -->、backend-web
> `--features a11y --lib` **196 passed**<!-- counts-exempt -->；完整 workspace
> 回归 **2789 passed / 0 failed / 101 ignored / 271 targets**<!-- counts-exempt -->。
> 严格真实 Chrome smoke 末行 **`WEB SMOKE: PASS`**，日志
> `target\hidden-runs\20261213-145548-149-web-smoke-a11y-composite-focus-r5.out.log`。
> `node --check`、PowerShell 语法与 `cargo fmt --check` 通过；仍未 commit /
> tag / push / publish，0.14.0 仍为候选。
>
> **复合控件读屏激活归焦（2026-12-13，同一候选工作树，NON-RELEASE）**：
> Tabs / ListView / TreeView / Table / Accordion / DatePicker 的虚拟无障碍动作
> 现在与鼠标激活路径一致，成功后请求父控件自身焦点；Slider / SplitView /
> NumberInput 的 `step` / `set_value`、ComboBox 的 `collapse` 与 Dock 虚拟
> 分隔条的步进/设值也统一归焦。Accordion 即使目标展开态未变化，也会把活动
> 头部移到被操作节并归焦；Web 焦点代理对带 `aria-expanded` 的活动 button
> 追加播报 `；已展开` / `；已折叠`。
> 定向验证：`y901-widgets` **531 passed / 1 ignored**<!-- counts-exempt -->、
> backend-web `--features a11y --lib` **196 passed**<!-- counts-exempt -->；
> 完整 workspace 回归 **2789 passed / 0 failed / 101 ignored / 271 targets**
> <!-- counts-exempt -->，native / wasm32 `--all-targets` check、三组 clippy
> `-D warnings`、fmt、`git diff --check`、`node --check`、PowerShell 语法、
> doc links/truth、inventory **233 binaries / 2880 tests**<!-- counts-exempt -->
> 均通过。严格真实 Chrome smoke 末行 **`WEB SMOKE: PASS`**，日志
> `target\hidden-runs\20261213-142955-217-web-smoke-final-value-focus.out.log`。
> 仍未 commit / tag / push / publish，0.14.0 仍为候选。
>
> **Checkbox / Switch / RadioGroup 无障碍与 Web 真实验收（2026-12-13，同一候选工作树，NON-RELEASE）**：
> 读屏器 `click` / `toggle` 与单选虚拟项 `select(index)` 现在和鼠标一样请求
> 控件焦点；`RadioGroup` 把选中项同时写为 `active_descendant`，Web 焦点代理
> 可按角色播报 `复选框；已勾选`、`开关；已打开`、
> `单选按钮组；当前单选按钮：每日构建`，不再重复内部 `true` / `on`。
> 新增 `www/a11y-toggles.html`、`y901_start_a11y_toggles` 与 CDP
> `a11y-toggles` 模式，并接入严格 `web-smoke.ps1` 第 13e 步：真实无头 Chrome
> 中各控件初始 `aria-checked=false`，默认激活后复选框/开关与 Chrome AX
> checked 同步翻为 `true`，单选组由"稳定版"切到"每日构建"且焦点归组。
> 隐藏桌面严格 smoke 末行 **`WEB SMOKE: PASS`**，日志
> `target\hidden-runs\20261213-132631-960-web-smoke-a11y-toggles-r3.out.log`。
> 定向：a11y ARIA **44 passed**<!-- counts-exempt -->、
> backend-web `--features a11y --lib` **195 passed**<!-- counts-exempt -->、
> native / wasm32 `--all-targets` check、三组 clippy `-D warnings`、fmt、
> `node --check` 与 PowerShell 语法检查通过<!-- counts-exempt -->。默认 workspace
> 回归保持 **2786 passed / 0 failed / 101 ignored / 271 targets**，inventory
> **233 binaries / 2877 tests**（`a11y` feature 专属测试不计入默认清单）。
> 仍未 commit / tag / push / publish，0.14.0 仍为候选。
>
> **Slider 无障碍与 Web 真实验收（2026-12-13，同一候选工作树，NON-RELEASE）**：
> `Slider` 会话语义补齐水平方向与 `click` 聚焦动作；有限越界 `set_value`
> 仍钳制到 0..1，NaN/Inf、错误类型和非法 `step.delta` 返回 `Ignored`。
> Web ARIA 投影把方向白名单从 `separator` 扩到 `slider` / `scrollbar`，
> 因此 Chrome 能看到 `aria-orientation=horizontal`。新增
> `www/a11y-slider.html`、`y901_start_a11y_slider` 与 CDP `a11y-slider`
> 模式，并接入严格 `web-smoke.ps1` 第 13d 步：真实无头 Chrome 中滑杆以
> `role=slider`、`horizontal`、0..1 范围进入 AXTree；默认激活后镜像焦点为
> `slider-demo`，焦点代理播报 `滑块；水平；当前值：0.40`；`ArrowRight`
> 一次 5% 步进后 DOM `aria-valuenow`/`aria-valuetext`、AX 与代理描述同步为
> `0.45`。隐藏桌面严格 smoke 末行 **`WEB SMOKE: PASS`**，日志
> `target\hidden-runs\20261213-125854-846-web-smoke-a11y-slider-3.out.log`。
> 定向：Slider **14 passed**<!-- counts-exempt -->、a11y ARIA **44 passed**
> <!-- counts-exempt -->、wasm `a11y` check、`node --check` 与 PowerShell
> 语法检查通过<!-- counts-exempt -->。完整 workspace 回归
> **2786 passed / 0 failed / 101 ignored / 271 targets**，inventory
> **233 binaries / 2877 tests**。仍未 commit / tag / push / publish，
> 0.14.0 仍为候选。
>
> **SplitView 无障碍与 Web 真实验收（2026-12-13，同一候选工作树，NON-RELEASE）**：
> `SplitView` 分隔条现在声明方向（左右分栏 `Vertical`、上下分栏
> `Horizontal`）、0..1 比例、0.02 步长与 `click` / `step` / `set_ratio`。
> 默认激活只请求聚焦分隔条；`step` 的 `delta=±1` 换算 2% 调整，
> `set_ratio` 与键盘/拖拽共用最小尺寸夹紧；NaN / Inf / 字符串参数与已到
> 边界后的步进都返回 `Ignored`。新增 `www/a11y-split.html`、
> `y901_start_a11y_split` 与 CDP `a11y-split` 模式，并接入严格
> `web-smoke.ps1` 第 13c 步：真实无头 Chrome 中分隔条为 `separator`、
> `vertical`，初始值 `0.28`；默认激活后镜像焦点为 `split-demo`，焦点代理
> 播报 `分隔条；垂直；当前值：0.28`；`ArrowRight` 后 DOM
> `aria-valuenow`/`aria-valuetext` 与代理描述同步为 `0.30`。隐藏桌面严格
> smoke 末行 **`WEB SMOKE: PASS`**，日志
> `target\hidden-runs\20261213-123556-904-web-smoke-a11y-split.out.log`。
> 定向：`split_keyboard` **5 passed**<!-- counts-exempt -->、backend-web
> `--features a11y --lib` **193 passed**<!-- counts-exempt -->、三 crate
> all-targets clippy `-D warnings`、wasm `a11y` check、`node --check` 与
> PowerShell 语法检查通过<!-- counts-exempt -->。完整 workspace 回归
> **2783 passed / 0 failed / 101 ignored / 271 targets**，native 与 wasm32
> `--all-targets` check 通过，inventory **233 binaries / 2874 tests**
> （`a11y` feature 专属测试不计入默认清单）。仍未 commit / tag / push /
> publish，0.14.0 仍为候选。
>
> **Dock 分隔条 Web 真实 Chrome 验收（2026-12-13，同一候选工作树，NON-RELEASE）**：
> Web 焦点代理补上 `separator` 角色映射：活动分隔条播报
> `分组；当前分隔条：左侧分隔条；垂直；当前值：200`，方向/当前值不再退化为
> “控件/当前项”。新增 `www/a11y-dock.html`、`y901_start_a11y_dock` 与
> `web-cdp-probe.mjs` 的 `a11y-dock` 模式，并把第 13b 步接入严格
> `web-smoke.ps1`：真实无头 Chrome 中三条 `separator` 进入 AXTree（左右
> `vertical`、底部 `horizontal`），默认激活后 Dock 获得焦点、
> `aria-activedescendant` 指向对应分隔条；方向键调整后 DOM
> `aria-valuenow` / `aria-valuetext` 与 AX 活动后代同步（左侧 200→216、
> 底部 120→136）。Chrome AX 对 `separator` 只暴露 `orientation` 与
> `settable`，不导出数值范围，因此当前值播报由焦点代理承担。隐藏桌面严格
> smoke 末行 **`WEB SMOKE: PASS`**，日志
> `target\hidden-runs\20261213-121538-755-web-smoke-a11y-dock-2.out.log`。
> 定向：backend-web `--features a11y --lib` **192 passed**<!-- counts-exempt -->、
> backend-web a11y all-targets clippy、wasm `a11y,devtools` check、`node --check`
> 与 PowerShell 语法检查通过。默认 workspace 回归保持
> **2781 passed / 0 failed / 101 ignored / 271 targets**，inventory
> **233 binaries / 2872 tests**（`a11y` feature 专属测试不计入默认清单）。
> 仍未 commit / tag / push / publish，0.14.0 仍为候选。
>
> **Dock 分隔条独立无障碍节点（2026-12-13，同一候选工作树，NON-RELEASE）**：
> `DockLayout` 的每条可见分隔条现在导出独立虚拟语义节点
> `dock#split-left|right|bottom`：角色 `splitter`，标签“左侧/右侧/底部分隔条”，
> 方向随侧别（左右 `Vertical`、底部 `Horizontal`），携带当前请求尺寸、
> `side_limit` 范围与 16px 步长，并声明 `click` / `step` / `set_value`。
> 虚拟节点不声明 `focus`；默认激活会调用 `activate_side` 并把焦点请求回
> Dock，Dock 持焦时 `active_descendant` 跟随当前活动分隔条。`step` 是抽象
> ±1，按 16px 换算，三侧“增大值”方向一致；越界步进返回 `Ignored`，不持续
> 重排。隐藏侧后对应节点消失、`a11y_virtual_parent` 返回 `None`，显示后恢复。
> AccessKit 导出 `Splitter` + orientation + numeric range/step，`step` 映射
> `Increment` / `Decrement`，`set_value` 映射 `SetValue`；Web ARIA 映射
> `role=separator`、`aria-orientation` 与范围值。定向验证：
> `y901-a11y --lib` **93 passed**<!-- counts-exempt -->、DockLayout
> **22 passed**<!-- counts-exempt -->、`y901-widgets --lib`
> **527 passed / 1 ignored**<!-- counts-exempt -->、`y901-ui --lib`
> **307 passed**<!-- counts-exempt -->、三 crate all-targets clippy
> `-D warnings` 与 fmt 通过<!-- counts-exempt -->。新增测试覆盖虚拟节点
> 状态/显隐、默认激活后的 Dock 焦点与 `active_descendant`、步进/设值夹紧及
> 非法输入拒绝。隐藏桌面完整工作区回归 **2781 passed / 0 failed / 101
> ignored / 271 targets**（含 doctest）<!-- counts-exempt -->；native 与
> wasm32 `--all-targets` check、workspace all-targets clippy
> `-D warnings` 均通过，inventory
> **233 binaries / 2872 tests**。仍未 commit / tag / push / publish，0.14.0
> 仍为候选。
>
> **DockLayout 焦点安全显隐（2026-12-13，同一候选工作树，NON-RELEASE）**：
> `UiTree` 在每次布局后重新校验焦点是否仍在活动主树或打开浮层中，并要求目标
> 仍满足 `focusable() && !disabled()`。`DockLayout::hide_side` 隐藏当前聚焦
> 面板后，框架焦点、`focus_path` 与语义快照在一次布局内清空；若布局缓存整体
> 跳过，只要有焦点或待补失焦也会做轻量检查。面板对象仍由 Dock 持有时无法
> 立即派发 `Focus(false)`，因此按 `(id, generation)` 记录一次待补失焦，重新
> 挂回后的下一次布局补发，清理控件内部的焦点环、IME 组合态与键盘门控。
> 若面板在 show 后、下一次布局前又被 `set_focus`，先补失焦再重建聚焦镜像；
> `(id, generation)` 去重防止同 id 新实例把旧记录误当成本实例。定向验证：
> `y901-ui --lib` **307 passed**<!-- counts-exempt -->、UI `focus_reconcile_tests`
> **2 passed**、`y901-widgets --lib` **524 passed / 1 ignored**<!-- counts-exempt -->、
> DockLayout **19 passed**、UI/widgets all-targets clippy `-D warnings` 与 fmt /
> `git diff --check` 通过<!-- counts-exempt -->。完整工作区回归
> **2776 passed / 0 failed / 101 ignored / 271 targets**（含 doctest，
> `native_popup_stack` 已按新语义显式恢复弹层焦点）<!-- counts-exempt -->；
> 仍未 commit / tag / push / publish，0.14.0 仍为候选。
>
> **Web ComboBox 收起与展开态播报（2026-12-13，同一候选工作树，NON-RELEASE）**：
> Web 隐藏 ARIA 镜像的默认激活现在区分组合框状态：`combobox` 折叠时仍只投
> `click`，由控件自身打开；已展开且声明 `collapse` 时追加 `collapse`，
> 因此读屏器对展开态 ComboBox / DatePicker 执行默认激活可以真正收起弹层，
> 不再打开两次或静默无效。隐藏 IME 焦点代理的描述新增 `已展开` / `已折叠`，
> 与 `aria-expanded` 同源，读屏器在真实焦点仍位于原生代理时也能听到状态。
> 定向验证：Web ARIA 190 passed、backend-web `--features a11y` all-targets
> clippy `-D warnings`、`node --check` 与 PowerShell 语法检查通过<!-- counts-exempt -->；
> 严格真实 Chrome smoke 在隐藏桌面 **PASS**：`composites` 新增的
> `ARIA click -> combo open` 与 `ARIA click -> combo closed` 两步都验证了
> 控件自身弹层、焦点代理描述和 Chrome AX `activedescendant`。边界：默认 Web
> 焦点代理仍不改成 `combobox` / `spinbutton` 角色，输入法安全优先；本次只补
> 状态播报与默认激活动作。仍未 commit / tag / push / publish，0.14.0 仍为候选。
>
> **DockLayout 运行期显隐（2026-12-13，同一候选工作树，NON-RELEASE）**：
> `DockLayout` 新增 `hide_side` / `show_side` / `set_side_visible` 与
> `is_side_visible` / `has_hidden_side`。隐藏面板保留对象、请求尺寸和订阅，
> 但会真正离开 `children()`，因此不再参与布局、绘制、命中、焦点遍历或语义树；
> 显示时按左/中/右/底固定树序重新插入。新增语义动作
> `set_left_visible` / `set_right_visible` / `set_bottom_visible`（参数
> `visible: bool`）和 `left_hidden` / `right_hidden` / `bottom_hidden` 状态。
> 拖拽中的隐藏请求会被拒绝；隐藏活动分隔条会把活动项切到下一个可见分隔条。
> 同时补上 `Widget::as_any_mut`，使文档里的
> `node_as_mut::<DockLayout>()` 真正可用；`release_textures` 与 `on_unmount`
> 递归覆盖活动及隐藏面板，避免隐藏子树在卸载时漏掉资源回收。定向验证：
> DockLayout **14 passed**<!-- counts-exempt -->，`y901-widgets --lib`
> **519 passed / 1 ignored**<!-- counts-exempt -->，
> widgets doctest **6 passed**，`y901 --lib` **5 passed**，widgets all-targets
> clippy `-D warnings` 与 fmt / `git diff --check` 通过<!-- counts-exempt -->。
> 隐藏桌面完整工作区回归 **2769 passed / 0 failed / 101 ignored / 271
> targets**（含 doctest）<!-- counts-exempt -->；仍未 commit / tag / push /
> publish，0.14.0 仍为候选。
>
> **无障碍激活链路补齐（2026-12-13，同一候选工作树，NON-RELEASE）**：
> `ComboBox` / `DatePicker` 现在声明 `expand` / `collapse`：展开走真实
> `request_popup`，收起请求关闭自己的浮层；重复动作幂等，`semantics().expanded`
> 与真实生命周期同源。Web 默认激活在节点没有 `click` 时，按
> `dismiss` / `close` / `retry` / `action` / `open` / `toggle` / `select`
> 的固定优先级回退到已声明主动作；`slider` 移出默认 click 角色，增减必须走
> `step` 或 `SetValue`。`TooltipHost` 在焦点进入子树时立即显示提示、失焦
> 收起，焦点态下鼠标移出不会关闭；提示文本导出为可访问 `description`，
> 气泡本体使用 `LiveRegion::Polite`。`NumberInput` 的读屏 `click` 只请求焦点，
> 不建立编辑缓冲也不提交数值；文本 ValuePattern `SetValue` 则立即解析提交，
> 越界钳制、非法文本拒绝且不通知，浏览器全文镜像仍走 `set_text_selection`。
> `cargo doc` 的三处 rustdoc 警告已修，
> `DockLayout` / `DockSide` / `DockState` 已补齐根导出与两级 prelude，
> rustdoc 用法改走 widgets prelude，并有门面 prelude 回归；`COOKBOOK.md`
> 新增四区布局、状态快照恢复与键盘/分隔条边界说明。
> `RUSTDOCFLAGS=-D warnings` 下 `y901-ui` 文档构建通过。
> 定向验证：ComboBox 13、DatePicker 24、NumberInput 35、Tooltip 10、
> AccessKit 91、Web lib 195，全部通过<!-- counts-exempt -->。
> 完整 `gate.ps1 -Online -WebSmoke -A11ySmoke` 返回 **`GATE OK`**：
> workspace **2763 passed / 0 failed**（baseline 2713）、inventory
> **233 binaries / 2854 tests**、clippy 0 warning、严格真实 Chrome Web smoke
> PASS、模板生命周期/像素基线/rustdoc/版本一致性全过、`cargo audit`
> **0 vulnerabilities**；日志
> `target/hidden-runs/20261213-083539-523-gate-web-a11y-refine-r4.out.log`。
> `-WebPerf` 本轮未启用。Linux WSL 侧 `linux-verify.sh` **16/16 步
> `EXIT_0` / `LINUX VERIFY: OK`**，全 workspace **2681 passed / 48 ignored /
> 271 targets**、`SKIP_COUNT=0`；本轮改动只涉及 Win32 平台代码，X11 全部
> 回归仍通过。Linux 计数文件因 `WORKTREE_DIRTY=41` 仅存档
> `target/linux-numbers-20261213-r4.txt`，未提交伪证据。
> 边界：AccessKit 的 `Increment` / `Decrement` 目前不会被 Windows UIA /
> AT-SPI 适配器直接暴露为独立增减接口；真实数值修改仍走 `SetValue` 与
> `SmallChange`。仍未 commit / tag / push / publish，0.14.0 仍为候选。
>
> **无障碍语义收口（2026-12-13，同一候选工作树，NON-RELEASE）**：
> AccessKit 的 `Click` 不再一律压成 `click`。渲染语义树时按节点记录默认激活
> 动作（`click` / `toggle` / `dismiss` / `close` / `open` / `action` / `retry`），
> 平台回派只对**真实控件**使用该映射；虚拟行/菜单标题仍收到通用 `click`，
> 由父容器翻译成带 index 的 `select*` / `open`，不会丢参数。
> `text_input` 在 AccessKit 出口按语义细化：`multiline` → `MultilineTextInput`，
> `sensitive` → `PasswordInput`（敏感优先），公开 `Role`、查询与主题色槽不变。
> 声明 `step(delta)` 的 `NumberInput` / `Slider` 现在同时导出 AccessKit
> `Increment` / `Decrement`，回派为 `step(delta=±1)`；无范围的数值框仍不伪造
> RangeValue。ARIA 角色表补齐 `radio_group → radiogroup`、`tooltip → tooltip`；
> `TooltipHost` 宿主语义不再把内部 id 当 label，只保留 `tooltip` prop。
> 定向验证：`y901-a11y --lib` **91 passed / 0 failed**；Slider / Tooltip
> 定向用例全绿。全工作区回归与发布门禁仍需在本轮结束后复跑。
>
> **NumberInput 无障碍角色拆分为 spinbutton（2026-12-13，同一候选工作树，NON-RELEASE）**：
> `NumberInput::role()` 现在返回新增的 `Role::NUMBER_INPUT`，不再冒充普通
> `text_input`。AccessKit 导出 `SpinButton`，Web ARIA 导出 `spinbutton`，
> 当前值、范围与步长继续走既有 `aria-value*` / AccessKit 数值字段；主题通过
> `Theme::slot()` 的别名仍取 `text_input` 色槽，因此画面不变。平台层新增
> `Role::is_text_editing()` 作为唯一文本编辑判定，Web `keydown` 闸门与 Win32
> IME 焦点环都已改用它；Web 可编辑镜像同时接受 `textbox` 与 `spinbutton`，
> 避免数值框因语义升级退回旧隐藏代理。定向回归覆盖角色映射、ARIA 范围值、
> 焦点代理描述、可编辑镜像资格与 Win32 文本角色集合。
> 边界要诚实：Web **默认**隐藏 IME 焦点代理仍是原生 `<input>`（不改 `role`，
> 避免破坏输入法），因此真实焦点 AX 角色仍是 textbox；`spinbutton` 语义在
> ARIA 镜像节点与启用 `web-editable-mirror` 后的可编辑镜像路径生效。无
> `.range()` 的数值框不导出 numeric RangeValue，避免 UIA 退化成 `0..0`。
>
> **文本控件 Shift+点击扩展选区（2026-12-13，同一候选工作树，NON-RELEASE）**：
> `TextInput` / `TextArea` / `NumberInput` 的鼠标按下现在读取
> `modifiers.shift`：保留当前选区锚点，把光标延伸到点击位置；拖拽仍从原锚点
> 继续扩展。Shift+点击不会触发双击选词/全选，也不会作为下一次双击判定的起点。
> 三个控件各有回归用例，覆盖无选区时的锚点扩展与 `last_click` 清理。
>
> **NumberInput 全文代理与剪贴板（2026-12-12，同一候选工作树，NON-RELEASE）**：
> `NumberInput` 接入 widgets 层共享的 `Clipboard` 抽象（`NullClipboard` 为默认，
> 可 `.with_clipboard(...)` 注入系统剪贴板），并复用 `TextBuffer` 撤销栈。
> 新增 `Ctrl+A/C/X/V/Z/Y`、`Ctrl+←/→` 按词移动与按词删除；粘贴内容按与键入
> 相同的规则逐字符过滤（数字、单小数点、前导负号），再整批写入一次，整次粘贴
> 只产生一个撤销步骤。鼠标点击按真实字形宽度定位光标；首次点击的落点会等到
> `Focus(true)` 建立编辑缓冲后生效。左键拖拽可跨文扩展选区并在拖出控件后
> 继续跟随指针，双击全选当前数值文本；双击间隔默认跟随
> `UiTree::set_double_click_window`，也可用 `.double_click_window(...)` 覆盖。
> 语义新增
> `multiline=false`、`anchor` / `cursor` 与 `set_text` action，Web 隐藏代理改为
> 全文 + 选区代理；`set_text_selection` 会过滤非数值字符并把光标重映射到净化后
> 的字节偏移，避免 DOM 快照把非法字符或半个字符带进编辑缓冲。Web 闸门下
> `Ctrl+X/Z/Y` 由框架唯一执行，`Ctrl+V` 原生粘贴与框架缓存通过全文快照收敛。
> 本轮同时修复 `sanitize_numeric_text` 在前导负号移到开头时未整体后移既有偏移
> 的问题；例如隐藏代理快照 `"0-"`、光标 1 现在稳定收敛为 `"-0"`、光标 2。
> 本地临时真实 Chrome CDP 验收（运行后已撤掉临时页面/探针改动）覆盖：初始
> `7.00` 代理同步、`12a.5.6 -> 12.56` 过滤与光标 5、`Ctrl+X` 单次删除并写入
> 剪贴板、`Ctrl+V` 单次恢复、`Ctrl+Z/Y` 框架撤销/重做、粘贴 `9x.8.7 -> 9.87`，
> 以及上述前导负号快照偏移；再次运行严格 `web-smoke.ps1` 末行
> **`WEB SMOKE: PASS`**。
> 验证：`widgets --features shaping --lib` **505 passed / 1 ignored**<!-- counts-exempt -->；
> `y901-backend-web --lib` **132 passed**<!-- counts-exempt -->；隐藏桌面
> `cargo test --workspace` **2746 passed / 0 failed / 101 ignored / 271 targets**<!-- counts-exempt -->；
> workspace all-targets clippy `-D warnings`、wasm32 all-targets check、fmt、
> `git diff --check`、doc-truth 与 doc-links PASS。本轮仍未 commit / tag / push /
> publish；0.14.0 仍为候选。
>
> **按词删除与 IME 删除防线（2026-12-12，同一候选工作树，NON-RELEASE）**：
> `TextBuffer` 新增 `delete_word_left()` / `delete_word_right()`；
> `TextInput` / `TextArea` 将 `Ctrl+Backspace` / `Ctrl+Delete` 映射到按词删除。
> 词扫描从逐 `char` 分类改为 UAX #29 扩展字素簇级：簇首字符决定词/非词，
> 组合重音、印度语系簇与 emoji ZWJ 序列不会被拆开；`Ctrl+←/→`、双击选词与
> 按词删除共用同一组边界。IME 预编辑串非空时，普通及 `Ctrl` 删除键在进入
> 快捷键分支前即被组合态消费，不修改正文、撤销栈或 revision。Web 键盘闸门
> 同时阻止隐藏代理原生的 `Ctrl+Backspace/Delete`，只转发框架一次，避免 DOM
> 与缓冲双删。
> 验证：`y901-ui --lib` **304 passed**<!-- counts-exempt -->；`widgets --features shaping --lib`
> **492 passed / 1 ignored**<!-- counts-exempt -->；`text_editing` + `text_m1_property` 集成测试
> **5 passed**<!-- counts-exempt -->；`y901-backend-web --lib` **132 passed**<!-- counts-exempt -->；隐藏桌面
> `cargo test --workspace` **2722 passed / 0 failed /
> 101 ignored / 271 targets**<!-- counts-exempt -->；all-targets clippy
> `-D warnings`、wasm32 all-targets check、fmt、`git diff --check`、doc-truth
> 自检/实跑与 doc-links PASS；严格真实 Chrome smoke（RTX 4060 / WebGL2，
> 无 `-AllowSkip`）实测 `wordDeleteLeft='alpha beta  '`、
> `wordDeleteRight='beta  '`，末行 `WEB SMOKE: PASS`。
> 本轮未 commit / tag / push / publish；0.14.0 仍为候选。
>
> **Safari 证据携带被测 bundle（2026-12-12，0.14 候选）**：
> 本机在 Windows 上重建 Workbench release wasm 后，与 macOS Safari
> artifact 的 `bundle.hash` 不一致（Rust wasm codegen / 路径元数据跨宿主
> 不可逐字节复现）。修复方式不是放宽校验，而是让 `.github/workflows/safari.yml`
> 在 smoke 后把 `examples/workbench/web` 复制进 evidence artifact 的
> `bundle/`，并让 `check-safari-evidence.mjs` 新增
> `--artifact-bundle-root`：优先对 macOS 实际测试过的 bundle 重算哈希，
> 同时仍校验 `index.html` 与受跟踪源文件一致、commit/run/PNG/ARIA 全部绑定。
> `check-release-readiness.ps1` 检测到 `bundle/` 时自动传入该参数；旧 artifact
> 仍走本地源码树哈希回退。workflow、checker 与 readiness 自检/静态守卫通过后
> 需重新跑 CI/Safari 并重新取证；0.14 仍未 tag / publish。
>
> **Shaped Label CI 修复与远端全绿（2026-12-12，0.14 候选）**：
> Linux Noto 字体下 `shaped_text_label` 暴露两个问题：行尾空格被计入绘制宽度，
> 以及 run 级绘制让旧“每行一次 `draw_text`”计数失真。新增
> `RenderCtx::draw_text_line`：默认整行一次 shaping，内置 Soft/Gpu/D3D 后端
> 覆写为逐 run 绘制；`TextLabel` 绘制前裁剪行尾空白并按可见末尾裁剪 run。
> 提交 `9699619`（源码）与 `2beb352`（workbench `Cargo.lock` 刷新）。
> GitHub Actions `48960837824`（CI）与 `48960837825`（Safari）全绿。
> 本地 `shaped_text_label` **2/2**（Windows + WSL Noto）、`text_m1_matrix`
> **13/13**、`widgets --features shaping --lib` **488 passed / 1 ignored**、
> workspace lib clippy 与 wasm32 check PASS。工作树仍只保留本地测试资产；
> 0.14 仍未 tag / publish。
>
> **Bidi 光标视觉左右移动（2026-12-12，同一候选工作树，NON-RELEASE）**：
> `TextInput` / `TextArea` 的普通 `Left` / `Right` 在 shaped RTL 或混合 bidi
> 行上改为按完整视觉停靠点序列移动，不再直接按逻辑字节前后移动，也不再只
> 寻找最近 X。`shape_line_runs_with_visual_stops()` 保留 bidi run 边界上同一
> 逻辑偏移的两个视觉位置及其 run 下标；行盒 `carets` 继续按偏移去重，命中/
> 选区契约不变。同一 X 的不同逻辑边界逐个可达，精确重复的视觉位置会跳过；
> 编辑器记录最后一次视觉落点作为边界亲和性。Soft/Gpu/D3D 的
> `draw_text_line` 在空 `runs` 时回退为整行方向化绘制，避免近似行或自定义
> 行盒整行消失。`Home` / `End` 继续走视觉端点；跨软换行时 `Left` 到上一可视
> 行视觉右端、`Right` 到下一可视行视觉左端。纯 LTR、cell、密码与
> `Ctrl+Left/Right` 按词移动保持原语义。新增纯 RTL、混合 bidi、重复 X、
> Shift 扩选、软换行跨行、emoji ZWJ 簇边界与空 run 绘制回归。
> 验证：`y901-ui` **300 passed**，`widgets` **488 passed / 1 ignored**，
> `widgets --features shaping` **488 passed / 1 ignored**，`TextInput` 聚焦
> **45 passed**，`TextArea` 聚焦 **75 passed / 1 ignored**，`no_c_deps`
> **1 passed**；隐藏桌面 `cargo test --workspace` **2713 passed / 0 failed /
> 101 ignored / 271 targets**，新增空 run 绘制回归后
> `shaped_bidi_placement` **5 passed**；`y901-ui` + `y901-widgets` all-targets clippy
> `-D warnings`、fmt check、`git diff --check` PASS。本轮已按“只提交框架
> 源码/文档/工具，不提交测试与示例”整理为 3 个本地提交（`136c7da`、
> `a598bca`、`01707d0`）；提交后隐藏桌面 `cargo test --workspace --lib`
> **1630 passed / 0 failed / 4 ignored**、workspace lib clippy 与 wasm32
> check PASS。未 tag / push / publish；0.14.0 仍为候选。
>
> **Grid Auto 轨道 min-content 压缩（2026-12-12，同一候选工作树，NON-RELEASE）**：
> `Grid` 的 `Auto` 列在列总宽超过容器时，按各轨道的可压缩量从 max-content
> 比例收缩到子项真实 `min_content_size().w`。`Fixed` 列不压缩（跨格最长路仍可
> 撑开），`Fraction` 仍按剩余空间分配、跨格时受最长路下限约束；所有 `Auto`
> 触底后仍放不下则保留溢出，
> 由外层裁切，不会把文本压成零宽。压缩只在需要时测量 min-content，宽裕布局
> 不增加排版成本；`measure`、`arrange`、`height_for_width` 与跨格约束走同一
> 解析路径。新增 6 项轨道几何回归与 1 项真实 `TextLabel` 窄容器集成测试。
> 验证：`y901-ui --lib` **299 passed / 0 failed**，`grid_text_compress`
> **1 passed**；`widgets --features shaping --lib` **482 passed / 1 ignored**，
> Win32 shaping lib **220 passed / 2 ignored**，`no_c_deps` **1 passed**；
> 隐藏桌面 `cargo test --workspace` **2716 passed / 0 failed / 101 ignored /
> 275 targets**；
> `cargo clippy -p y901-ui -p y901-widgets --all-targets -D warnings` PASS。
> 本轮未 commit / tag / push；0.14.0 仍为候选，发布剩余风险不变。
>
> **单行输入 / 代码块分隔符收口（2026-12-12，同一候选工作树，NON-RELEASE）**：
> `TextInput` 的所有入口（初始化、`set_text`、`insert_text`、粘贴、IME、
> `set_text_selection`、字符键）现在都把完整 Unicode 段落分隔符集合以及
> VT/FF 强制断行归一化为一个空格；CRLF 只产生一个空格，
> UTF-8 字节 offset / 选区快照同步重映射，
> 不再让 `U+0085`、`U+2028`、`U+2029` 等把 Bidi 切出第二个段落并吞掉后续文本。
> `StyledText::push_code` 与 `append_code_text` 统一使用
> `paragraph_ranges()`：支持同一组分隔符，尾随分隔符保留一个空尾行，
> 流式追加不会把下一段拼进上一行；私有 `code_pending_cr` 记住孤立 CR，
> 使跨分片 CRLF（`"a\r"` + `"\nb"`）仍只产生一个换行，空追加保持该状态。
> 同一归一化已下沉到 `y901-widgets::single_line_text`，`Table` 单元格编辑器
> （`set_editing_text`、直接键入、IME 预编辑）与 `CommandPalette` 查询/预编辑
> 全部复用；`NumberInput` 明确拒绝所有行分隔符，只接受数值字符。
> 新增 Windows 后台测试工具 `scripts/run-hidden.ps1`：私有 Win32 Desktop +
> `CreateProcess(lpDesktop=...)` + Idle 优先级 + 1 个 Cargo job / 2 个测试线程 +
> 后台日志，实测子进程桌面名不在用户桌面，Win32 窗口事件测试与
> `y901-widgets --lib`、全 workspace 与 Chrome headless DOM 均通过；
> 不切换用户虚拟桌面、不产生任务栏按钮。
> 新增 NEL/FS/GS/RS/U+2028/U+2029、offset/snapshot、字符键归一化、
> 渲染命中、代码块一致性与 Table/CommandPalette/NumberInput 入口测试。
> 验证：`y901-widgets --lib` **482 passed / 1 ignored**；隐藏桌面后台
> `cargo test --workspace` **2709 passed / 0 failed / 101 ignored / 274 targets**；
> workspace all-targets clippy `-D warnings`、fmt check、静态 CI 守卫、
> wasm32 all-targets check PASS。
> 另补齐 `COMPONENT_CATALOG.md` 的 `dock` 条目，`check-doc-truth`
> **OK: version=0.14.0 examples=30 widgets=40**，`check-doc-links` OK。
> 本轮未 commit / tag / push；0.14.0 仍为候选，发布剩余风险不变。
>
> **文本折行语义修复（2026-12-12，同一候选工作树，NON-RELEASE）**：
> `ProportionalEngine` 新增公开 `WrapProbeStrategy`，默认 `Linear` 保留旧
> “首次溢出即停止”语义；`Exponential` 仅在调用方确认前缀宽度单调后显式启用，
> 候选探测为 O(log k)，但每次探测仍按前缀 shaping。策略已进入布局缓存键。
> 字素回退搜索上界钳到第一个强制机会，不再跨过 U+000B/U+000C 等强制断点。
> 段落分隔符补齐 `U+001C..=U+001E` 与 `U+0085`，`TextBuffer`、`wrap`、
> `ProportionalEngine` 使用同一集合；CRLF 的 LF 位置仍归属上一行。
> 验证：`y901-ui --lib` **293 passed**；`cargo test --workspace` PASS；
> clippy `-D warnings`、wasm32 workspace all-targets check、`cargo fmt --check`、
> `git diff --check`、静态 CI 守卫与 wasm 预算自检 PASS。真实 Chrome + NVIDIA
> RTX 4060 WebGL2 严格 smoke 末行 **`WEB SMOKE: PASS`**。release bundle 实测
> default **1,010,395 B**、a11y **1,175,332 B**、shaping **1,550,394 B**、
> webgl **1,065,999 B**，四套预算全过。本轮未 commit / tag / push；0.14.0
> 仍是候选，Safari/NVDA/Win32 真机证据仍是发布剩余风险。
>
> **最新本地测试快照（2026-12-12，0.14 干净候选树）**：
> Windows 默认 **2713 passed / 0 failed / 101 ignored / 271 targets**，
> `--include-ignored` **2898 passed**；Linux Xvfb + llvmpipe 直接 workspace
> **2715 passed / 0 failed / 48 ignored / 271 targets**，`real_window`
> **76 passed / 2 ignored**；`scripts/linux-verify.sh` **16/16 步
> `EXIT_0` / `LINUX VERIFY: OK`**（`SKIP_COUNT=0`）。Windows 计数证据绑定
> `HEAD=8f064ce` / `WORKTREE_DIRTY=0`，Linux 计数证据绑定 `HEAD=7bc7b73` /
> `WORKTREE_DIRTY=0`。
> 真实 Chrome 严格 Web smoke 末行 **`WEB SMOKE: PASS`**（真实 GPU WebGL2；
> `total_frame` 数值类型解析回归已由自检覆盖），证据
> [web-smoke-2026-12-11.log](evidence/cross-platform/web-smoke-2026-12-11.log)。
> 整合门禁 `gate.ps1 -WebSmoke -Online` 返回 **`GATE OK`**（含真实 Chrome
> 严格 smoke、workspace 测试计数、fmt、clippy、hash、docs 与在线 audit）。
> `perf-gate.ps1 -Offline` **9/9 PASS**（`ok=true`、`releaseReady=false`），
> 证据 [summary](evidence/performance/perf-gate-summary-2026-12-11-0.14.json)、
> [log](evidence/performance/perf-gate-2026-12-11-0.14.log)。
> 2026-12-11 在线快速 readiness：fmt、版本、semver、semver-checks、`cargo deny`、
> 凭据与 UIA/AT-SPI 机器取证 PASS；剩余 4 个 BLOCKED（脏树、tag、crates.io
> 上传、Linux 干净树绑定）与 3 个 FAIL（NVDA、Safari、Win32 IME）。
> 本轮新增修复：D3D11 Map/ResizeBuffers 保留原始 HRESULT 与事务化重建、
> session Close veto/quit token 顺序、X11 ConfigureWindow 请求序号归因与
> resize drawable、Win32 DPI/全屏/最小化事务；测试失败注入改为按 HWND
> 多槽隔离，X11 根 `Xft.dpi` 读写加锁串行化。新增 12 项回归后 Windows
> **2524 passed**、Linux **2442 passed**；随后软渲染直通 alpha source-over
> 在透明目标改用严格公式并保留不透明快路径，新增 3 项像素回归后 Windows
> **2527 passed**、Linux **2445 passed**，`linux-verify.sh` **16/16 步 OK**。
> **快捷键 action trace 收口（2026-12-11，同一候选工作树，NON-RELEASE）**：
> `UiTree` action trace 每条 entry 新增始终存在的 `shortcut`（`null` 或
> `index` / `binding` / `repeat` / `dispatched` / `suppressedReason` / `command`）；
> 命令只含身份字段，绝不包含 `Command::args`，桌面/Web 共用诊断包 allowlist 已同步。
> `www/debug.html` 以 `textContent` 显示
> `shortcut Ctrl+S · dispatched · app:save` 与
> `shortcut Ctrl+S · suppressed(repeatDisabled) · app:save`；
> `scripts/web-cdp-probe.mjs` 的 `debug-trace` 覆盖真实 Chrome Ctrl+S 与 autoRepeat，
> `scripts/web-smoke.ps1` 已将 20b 接入主严格 smoke。本轮聚焦实测：`y901-ui`
> shortcut **18 passed**、`y901-runtime` diagnostic **13 passed**、
> `y901-backend-web` lib **111 passed**、`y901-shell` web_debug **10 passed**；
> 四 crate all-targets clippy（`-D warnings`）、workspace/wasm32 all-targets check、fmt、
> `node --check` 与 `git diff --check` 均 PASS。真实 Chrome + NVIDIA RTX 4060
> WebGL2 的严格 smoke 为 **`WEB SMOKE: PASS`**（`FAIL_COUNT=0`、`SKIP_COUNT=0`）；
> 20b 证明的是事件层取消/派发与命令计数，不冒充真实 OS IME 或浏览器保存页完成。
> **Web 键盘可用性修复（2026-12-11，同一候选工作树，NON-RELEASE）**：
> `UiTree` 新增 `TabRoute { Leave, Widget, Traverse }` 与
> `tab_route(shift, ctrl, pending_steps)`；`tab_consumed` 现在是
> `tab_route(...) != Leave` 的兼容包装。未被 `Widget` 分支接管的普通
> Tab/Shift+Tab 在树内或非模态浮层内非边界位置 `Traverse`，到边界 `Leave`；
> 浮层内焦点只在浮层内遍历，不跳主树。
> 单 `TextArea` 开启 `tab_indents` 时，`Ctrl+Tab` 若没有不同目标返回 `Leave`，
> 不再形成键盘陷阱。`UiEvent::Key` 与 `KeyRepeat` 共用同一路由；modal 只认
> live/open 状态，已关闭或陈旧的 modal 不拦截 Tab。
> `UiTree::tab_wrap` 默认 `true`，Web `install` 调用 `set_tab_wrap(false)`，
> 边界不回绕。
> Web 用 `pending_tab_steps` 投影同帧尚未 dispatch 的 Tab：从倒数第二项 `save`
> 快速连按两次时，第一次 Traverse 到 `history`，第二次按投影直接 `Leave` 到
> `btn-refresh`，不回绕 `user-in`。`Leave` 时先 `set_focus(None)`；若返回
> `Vetoed`，阻止默认动作并保持 DOM 焦点；成功才移除未派发 Tab、`canvas.focus()`，
> 随后校验 `activeElement`。Web `keydown` 仍为
> `KeydownGate { prevent_default, forward }` 三元闸门：注册快捷键阻止并转发，
> 文本编辑 Ctrl+A/C/V/X/Backspace/Delete 最初放行仍转发；Ctrl+Z/Y 随后改为
> 阻止默认并转发（见下段），未注册
> Alt+Left/Right 与 Ctrl+PageUp/PageDown 放行且不转发。隐藏 IME 代理改为
> `tabindex="-1"`，canvas 重新获焦时转交当前代理，Tab 出口时先清框架焦点再把
> DOM 焦点放回 canvas。`Ctrl+Home/End` 仅在文本编辑角色阻止默认动作；
> `TextInput` 与 `NumberInput` 已实现文首/文末与 Shift 扩选，`NumberInput`
> 编辑缓冲改用 `TextBuffer`，支持光标、Delete 与选区绘制。严格 smoke（无
> `-AllowSkip`，真实 Chrome + NVIDIA RTX 4060 Laptop GPU WebGL2）exit 0，末行
> `WEB SMOKE: PASS`。20c 实际行：
> `[web-smoke] Tab exit target=user-in exit=btn-refresh tree-focus=cleared path=pass-in->port-in->cancel->save->history last=history repeat=port-in->cancel->save keyRepeat=+2 rapid=save->btn-refresh rapidMs=2 reenter=y901-ime-dev tab-order=user-in->pass-in nav=unprevented host-keydown+0 popstate=1`
> 本轮聚焦测试 `y901-ui --lib` **230 passed**、`y901-backend-web --lib`
> **122 passed**、`y901-widgets --lib` **450 passed / 1 ignored**、
> `y901-shell --lib` **26 passed**；backend-web all-targets、wasm32 check、
> clippy `-D warnings`、`web-editable-mirror` check、fmt 与 `node --check` 通过。
> 新入口 `scripts/web-tab-exit-probe.ps1` 输出 `TAB_EXIT_PROBE_EXIT` /
> `TAB_EXIT_RESULT`；严格 `scripts/web-smoke.ps1` 已接入 20c 且不允许 SKIP。
> 本次运行使用真实 Chrome + NVIDIA RTX 4060 Laptop GPU WebGL2，输出无 FAIL/SKIP
> 汇总（脚本只在有失败时打印 FAIL 计数；PASS 行未带 NON-RELEASE/skips 字样）。
> 审计后续项：Tab 出口与修饰导航键已修复，文本编辑原生/框架双路径已在
> 下一段补齐 Ctrl+X；Safari Meta/repeat 覆盖仍待验证。`0.14.0` 仍为候选/
> NON-RELEASE，未 tag、未上传 crates.io，本轮不改变发布判定；代码可提交，
> 但不得据此 tag 或发布。
> **Web 文本编辑 Ctrl+X 双路径修复（2026-12-11 历史方案，已由后文单一路由取代）**：
> 默认隐藏全文代理下，Ctrl+X 过去只触发浏览器原生删除，`TextInput` 未实现
> Ctrl+X，框架剪贴板缓存不更新，随后 Ctrl+V 读不到内容。Web 后端新增窗口级
> `cut` 监听：在原生删除前读取 active input/textarea 的 UTF-16 选区，
> `store_cut` 归一化 CRLF/Unicode 行分隔符并更新同步缓存，再用
> `ClipboardEvent.clipboardData.setData("text/plain")` 写纯文本（同步事件 API，
> 不依赖 Promise/权限）；不 `preventDefault`，原生 cut 继续删除并触发 `input`
> 全量快照，避免框架与原生各删一次。监听只处理 `Input` / `TextArea` 代理，
> 实验 contenteditable mirror 的 Range 剪切暂不接入；`TextArea` 既有 Ctrl+X
> 与该全量快照幂等。`backend-web --lib` **128 passed**（新增 5 个选区 helper
> 单测与 1 个 `store_cut` 单测），`widgets --lib` **450 passed / 1 ignored**；
> backend-web all-targets clippy `-D warnings`、fmt、`node --check` 与
> `git diff --check` PASS。严格真实 Chrome + NVIDIA RTX 4060 Laptop GPU WebGL2
> smoke（无 `-AllowSkip`）exit 0，末行 `WEB SMOKE: PASS`；实际字段：
> `[web-smoke] 文本编辑双路径 Q=adminQ undoQ=admin redoQ=adminQ backspace=admin replace=K undoReplace=admin cut='' cutClipboard=admin pasteAfterCut=admin`。
> 审计后续项：文本编辑双路径已补齐 Ctrl+X 剪切回环；Safari Meta/repeat 覆盖
> 与真实 OS IME 仍待验证。`0.14.0` 仍 NON-RELEASE，不 tag、不发布。
> **Web 文本编辑撤销与同帧快照收尾（2026-12-11，同一候选工作树，NON-RELEASE）**：
> 文本编辑焦点下 Ctrl/Cmd+Z/Y 现在 `prevent_default=true, forward=true`：
> 浏览器原生 undo/redo 会先改隐藏代理并产生全文快照，随后框架又执行一次自己的
> 撤销栈，实际消费两步历史；阻止默认后只由 `TextInput` / `TextArea` 的框架栈
> 执行。Ctrl+A/C/V 与 Backspace/Delete 仍保留原生默认动作，Ctrl+V 继续依赖
> `paste` 事件同步剪贴板；Ctrl+X 当时仍依赖原生 cut，随后在下段改为框架单一路由。
> `keydown_handler` 在入队 `RawEvent::KeyDown` 前用 `try_borrow_mut` 同步消费更早的
> pending 全文快照，借用冲突时安全留给帧后 apply；这样同帧 `Q → Ctrl+V`、
> `Q → Ctrl+A → Ctrl+C` 和 `Q → Ctrl+Z` 都能看到最新正文与选区。帧后
> `apply_pending_ime_edit` 保留为纯 input/IME 批次兜底。全量快照入队时同时淘汰
> 尚未派发的旧 `RawEvent::Ime { composition:true }`，避免提交后的 preedit 回挂。
> `TextInput` 补上桌面 Ctrl+X：复制选区、删除、记录一次撤销；当时认为 Web 原生
> cut 与该分支因同一选区、同一全文快照而幂等，下段复核后已改为单一路由。
> 本轮聚焦测试 `y901-backend-web --lib` **130 passed**、
> `y901-widgets --lib` **451 passed / 1 ignored**；backend-web all-targets clippy
> `-D warnings`、`web-editable-mirror` check、fmt、`node --check` 与
> `git diff --check` PASS。严格真实 Chrome + NVIDIA RTX 4060 Laptop GPU WebGL2
> smoke（无 `-AllowSkip`）exit 0，末行 `WEB SMOKE: PASS`；新增同帧字段：
> `[web-smoke] 同帧批处理 paste=adminQRACED undoPaste=adminQ redoPaste=adminQRACED copyClipboard=adminQ undoCopy=admin`。
> 已知非阻塞边界：同一 DOM 批内若在两个控制键之间插入文本快照，当前仍以最后
> 一次快照为准，较早排队的控制键可能看到更新后的正文；真实用户逐次按键通常
> 每个事件独立成批，现有同帧回归覆盖常见粘贴/复制/撤销序列。Safari Meta/repeat
> 与真实 OS IME 仍待验证。`0.14.0` 仍 NON-RELEASE，不 tag、不发布。
> **Web 键盘 Ctrl+X 单一路由收尾（2026-12-11，同一候选工作树，NON-RELEASE）**：
> 复核确认“原生 cut + 框架 Ctrl+X”仍有两次删除逻辑和两次剪贴板写入：普通路径
> 最终文本一致，但缓冲与 DOM 选区一旦有偏差，可能产生第二条历史或重复回调。
> 现在文本编辑焦点下 Ctrl/Cmd+X 与 Z/Y 一样 `prevent_default=true, forward=true`，
> 由 `TextInput` / `TextArea` 唯一执行复制选区、删除、记录一次撤销；窗口级
> `cut` 监听保留，仅服务右键菜单等非键盘原生路径。`backend-web --lib`
> **131 passed**、`widgets --lib` **452 passed / 1 ignored**（新增 TextArea
> 剪切/撤销单测）；严格真实 Chrome +
> NVIDIA RTX 4060 Laptop GPU WebGL2 smoke（无 `-AllowSkip`）exit 0，末行
> `WEB SMOKE: PASS`，字段 `cut='' / cutClipboard=admin / pasteAfterCut=admin`。
> TextArea 全选替换另加同页普通 DOM `textarea` 对照：普通控件与 Y901 代理都在
> `Input.insertText` 后折叠到文末（`cdpInsertSelection=False/True`,
> `rawReplacement=5/5`）。原先用 `ArrowRight` 规范合成选区的步骤已删除，替换后
> 直接断言 cursor/anchor，避免方向键掩盖真实选区回归。
> `0.14.0` 仍 NON-RELEASE，不 tag、不发布。
> 以下 2026-12-10 记录是上一轮本地验收，保留为历史。
> **上一轮本地验收（2026-12-10，0.14 发布候选，NON-RELEASE）**：
> Web/Safari 证据链已收紧：`check-safari-evidence.mjs --require-release` 要求
> 当前 HEAD、GitHub Actions 数值 run/attempt、24 小时时效和两张真实 PNG
> （结构、CRC、尺寸、哈希、非纯色）；Workbench release 的
> renderer/event/tree/debug/clipboard/text probes 全部留在 `devtools` 后，
> JS/WASM 双端禁导出。真实 Chrome 严格 Web smoke 末行 `WEB SMOKE: PASS`，
> Workbench release smoke `PASS`，release wasm **1,405,074 / 1,835,008 B**。
> 本机默认 `perf-gate.ps1 -Offline` **9/9 PASS**，summary 为
> `ok=true`、`releaseReady=false`（仅因脏工作树）；证据
> [perf-gate](evidence/performance/perf-gate-2026-12-10-0.14-candidate.log)、
> [summary](evidence/performance/perf-gate-summary-2026-12-10-0.14-candidate.json)。
> 2026-12-10 23:07 复跑时机器为电池供电（`Discharging=True`，
> `% Processor Performance` 约 60%），结果为 8/9：仅 shaped p95
> 4.05–4.47ms 超过 4ms 预算；同机早先插电状态下 shaped p95 为
> 1.17–1.21ms。该复跑是环境限频，不作为发布证据，也不调整性能预算。
> X11 把 IME 焦点身份观察扩展到 `after_frame`，覆盖 idle/动画/命令导致的无
> 事件焦点变化；剪贴板统一 500ms deadline，IBus Drop detach，`XdndAware`
> 在映射前写入。真实缺陷修复：旧连接迟到的 `FocusOut` 不再按当前
> `active_ime_target` 误清新 owner，而是查询最终 X input focus、忽略
> `GrabKeyboard` 瞬态回弹，仅清理实际失焦来源。复验：X11 真实 `xvfb-run`
> **301 passed / 0 failed / 7 ignored**（`real_window` **73 / 2 ignored**），
> Win32 lib **193 / 2 ignored**，`cargo check --workspace --all-targets`、
> `y901-ui`/`y901-widgets`/`y901-a11y` 全绿；Safari/IME 选择器自检与静态守卫
> 全绿。`check-release-readiness.ps1` 仍是 FAILED/NON-RELEASE：工作树脏、
> tag 与 crates.io 上传未做、Safari artifact 缺失、NVDA/IME 旧证据 provenance
> 不合格、Linux 证据不绑定干净树；readiness 的离线运行仍显示 deny BLOCKED，
> 但独立的在线与离线 `cargo deny check` 已通过。不得 commit/tag/push/
> publish，除非用户明确授权。<!-- counts-exempt -->
> **会话生命周期硬化（2026-12-10，同一脏工作树，NON-RELEASE）**：Win32
> 增加 `SessionExitGuard`，与 X11 一样把线程正常返回、创建失败和 panic 收尾
> 统一到一次 `on_exit`；两端各有“finish 后再 drop 不重入”和“未 finish 的
> drop 必须回报一次”的单测。真实平台新增旧 `run_session(Vec::new())` no-op、
> 单窗口 close veto、双窗口 veto 汇总、X11 新入口实跑，以及协调器 Abort
> 路径的平台 `on_exit` 恰好一次计数。聚焦结果：
> Win32 lib **195 passed / 2 ignored**、`session_runtime` **7 passed**；
> X11 lib **169 passed**、`session_runtime --include-ignored` **9 passed**。
> 同一轮修复了最后的窗口退出竞态：`SessionHandle` 的 gate 检查与请求入队
> 现由同一把锁串行化，协调器收尾会先拒绝新请求、排空已接受请求，再发送
> 不可否决的 `Abort` 并等待窗口线程；属性更新触发后端 panic 时也会先执行
> 最终 Tick/命令清理再 unwinding。`window_session_contract` **16 passed**。
> `scripts/linux-verify.sh` 已把 X11 ignored 会话回归纳入 CI 第 16 步，
> 私有 Xvfb 下该步 **9 passed / 0 failed**；readiness 必需步骤与静态守卫同步。
> 平台级 Abort/on_exit 计数已补齐；尚未完成：干净树外部设备证据。X11 ignored
> 会话回归已进入 Linux CI 第 16 步。<!-- counts-exempt -->
> **控制接收端退出竞态（2026-12-10，同一脏工作树，NON-RELEASE）**：
> `WindowControlReceiver` 的最后一次 `try_recv` 与发送方入队之间原先存在窗口：
> 接收端已观察 Empty、发送方仍成功入队，随后 Receiver Drop 使 `focus` /
> `update_window` 的调用方既收不到成功也收不到失败。现在
> `WindowControlSender::send` 与接收端 Drop 共用 `accepting` 闸门：Drop 先在锁内
> 关闭接受并排空队列，再释放锁处理 pending，避免与属性表锁形成死锁；排空到
> `Focus` 记录 `FocusFailed`，`ApplyWindowAttributes` 回退 pending 并记录
> `WindowUpdateFailed`。回归
> `control_receiver_drop_rejects_late_send_and_reports_queued_focus`；runtime lib
> **97 passed**、`window_session_contract` **16 passed**、workspace
> `--all-targets` check、fmt、runtime clippy 全绿。
> `gate.ps1 -ReleaseEvidence -A11ySmoke` 的日志改写到
> `target/a11y-smoke-release.log`（通过 `-EvidenceOut`），不再在校验干净树后
> 重写 `docs/evidence/`；静态守卫已锁定。当前仍是非发布脏树。
> <!-- counts-exempt -->
> **帧循环 panic 收尾（2026-12-10，同一脏工作树，NON-RELEASE）**：
> `run_loop_inner` 的每一轮帧循环现在包在 `catch_unwind` 边界内。Host/后端
> 回调（含 `wait_events`、`host.event/idle/command`、`render/after_frame`、
> Inspector/诊断钩子与最终 Tick）若 panic，先调用 `tree.end_frame()` 和
> `finish_termination`，把清理命令送达 Host，再 `resume_unwind` 原始 payload；
> 收尾自身再次 panic 会被吞掉，避免二次 panic 直接 abort。窗口属性更新的
> 本地 panic 收尾已删除，统一交给外层边界，避免 final Tick 执行两次。
> 回归 `host_panic_still_runs_final_tick_cleanup_before_unwinding` 与既有
> `backend_panic_reports_window_update_failure_before_unwinding`；另补
> `backend_wait_panic_preserves_payload_even_when_cleanup_panics`，验证
> `wait_events` panic 后仍尝试最终 Tick，且收尾二次 panic 不替换原始 payload。
> runtime **99 passed**、`window_session_contract` **16 passed**、workspace
> `--all-targets`、fmt、runtime clippy 与 wasm32 全目标检查全绿；
> Win32 lib **195 passed / 2 ignored**、`session_runtime` **7 passed**。
> 这些回归使当前全量快照为 **2501 passed / 101 ignored / 271 targets**；
> `numbers.txt` 与 `test-baseline.txt` 已按实测刷新，当前仍是非发布脏树。
> <!-- counts-exempt -->
> **发布卫生与 consumer 收口（2026-12-10，NON-RELEASE）**：根锁文件与
> Workbench 锁文件已把已 yank 的 `serde 1.0.229` / `serde_core` /
> `serde_derive` 与 `pin-project-lite 0.2.17` 升到兼容的 `1.0.230` /
> `0.2.19`；`deny.toml` 删除已不存在的 `RUSTSEC-2017-0008` 豁免。
> `cargo deny --offline check` 为 `advisories ok, bans ok, licenses ok,
> sources ok`，全量测试仍为 **2486 passed / 0 failed / 101 ignored /
> 271 targets**。`check-packaging.ps1 -Online` **12/12** 可打包；独立
> path consumer 首次实跑发现 `scripts/check-consumer.ps1` 的
> `WindowRequest::Update` 测试代码缺少内部 `token`，修复后 **5/5** 通过。
> CI packaging job 已新增 local path consumer 步骤，并有静态守卫锁定。
> `cargo package` 的验证构建现在隔离到 `target\pkg-check\target`，不再向
> 工作区 `target\debug\deps` 写入未哈希 rlib；12/12 实跑前后根 target 中
> `liby901_shell.rlib` 的 mtime/SHA-256 不变，hello 示例恢复可编译。
> 同一工作树的本机严格 `gate.ps1` 未传 `-SkipGpu` 输出 `GATE OK`，
> `shaped_d3d` 与 `font_3c_pixels` 均实跑；模板 native + wasm 与 self-test
> 也通过。
> 当前工作树仍为脏树；这仍不是发布证据，不得 commit/tag/push/publish。
> <!-- counts-exempt -->
> **当前开发线（2026-12-10，`main@717fddd` 之后，工作树未提交/未推送）**：
> crates.io 最新已发布版本仍是 **`0.13.1`**；工作区版本已统一升到
> **`0.14.0`**（发布候选，尚未上传 crates.io、未创建 tag）。0.14 改动全部在
> 脏工作树中，**不可发布、不要 commit/tag/push**，除非用户明确授权。
> 候选说明见 [RELEASE_NOTES_v0.14.0.md](RELEASE_NOTES_v0.14.0.md)。
> 0.14 已完成的核心能力包括：`devtools`/诊断包隔离、原生 Inspector、Web 性能
> 强制基线、空 initial 多窗口会话 API、`Timer`/`UiTask`/`CancelToken`、
> `StatusBar`/`Accordion`，以及窗口位置/尺寸约束/可缩放性。
> 窗口属性支持 `Options::{position,min_size,max_size,resizable,with_window_attributes}`
> 启动期设置和 `SessionHandle::update_window` 运行期增量更新；Win32 使用
> `WM_GETMINMAXINFO` 与样式位并夹紧启动尺寸，X11 使用 `WM_NORMAL_HINTS` /
> `ConfigureWindow`，Web 明确返回 unsupported，平台失败通过
> `SessionEvent::WindowUpdateFailed` 回写。运行期更新现在区分“已确认”和
> “待确认”快照：只有平台成功回调才推进 confirmed，失败会回滚对应 pending，
> 连续更新不会因后续失败误删先前成功状态。X11 属性部分失败会把本地几何标记为
> 不确定并失效原点缓存；Win32 ShowWindow 后按最终窗口 DPI 重算启动位置与客户区。
> 本轮同时收口了 `UiTask` 克隆的独立任务级取消令牌、事件帧内新任务不被
> 本帧 `dt` 回溯扣减、Timer 等待的毫秒向上取整，以及 Inspector 极小视口、
> 关闭时导出请求清理和外部预开启 action trace 的保活。帧内新任务现在用
> `timer_frame_seq` 标记并跨本帧 `tick_animations` 保留，`next_timer_wait_after`
> 在帧结束后仍保持完整等待值，直到下一次 `begin_frame` 才开始计时。
> 最近回归：workspace 默认 **2527 passed / 101 ignored / 271 targets**，
> `--include-ignored` **2628 passed**；
> inventory **233 binaries / 2619 tests**。聚焦回归：Runtime lib **102 passed**、
> Win32 lib **201 passed / 2 ignored**、workbench **9 passed**、widgets lib
> **438 passed / 1 ignored**、`text_editing` **16 passed**；wasm32 全量检查、
> workspace clippy、Workbench 与
> Web 严格 smoke 均通过；本机 `gate.ps1 -WebSmoke` 输出
> `GATE OK`，`shaped_d3d`、模板 smoke、像素哈希、rustdoc 与在线 audit 0
> vulnerabilities 全过；脏工作树仍使该结论不能作为发布证据。另行补跑
> Win32 A11y smoke 全部 PASS；此前强制 Web 帧性能门禁 `PASS (enforce=True)`
> （2D + WebGL，800x600 / 1920x1080，3 轮 600 帧，无长帧）。Linux/Xvfb 直接全量
> workspace 测试（2026-12-11，Xvfb + llvmpipe）：
> **2445 passed / 48 ignored / 271 targets**，`real_window` **76 passed / 2 ignored**；
> `scripts/linux-verify.sh` 本轮 **16/16 步 `EXIT_0` / `LINUX VERIFY: OK`**，
> `SKIP_COUNT=0`。证据 [linux-verify-2026-12-11.log](evidence/cross-platform/linux-verify-2026-12-11.log)。
> 真实 Chrome 严格 Web smoke 末行 **`WEB SMOKE: PASS`**；Workbench release
> smoke **`PASS`**，release wasm **1,413,644 / 1,835,008 B**。证据
> [Linux 计数](evidence/linux-numbers.txt)、
> [Web smoke](evidence/cross-platform/web-smoke-2026-12-10.log)、
> [Workbench release smoke](evidence/cross-platform/workbench-web-release-smoke-2026-12-10.log)。
> **原生 Safari Web 门禁（2026-12-10，NON-RELEASE）**：新增
> `.github/workflows/safari.yml` 与 `scripts/web-safari-smoke.mjs`，固定
> `macos-15-intel`，用 Apple `safaridriver` 对 Workbench release 做真实 Safari
> 验收：五个 ARIA 节点、无调试导出、canvas 像素、Ctrl+K 命令面板与焦点归还。
> 探针没有 SKIP 分支；真实运行强制 40 位 commit、run id 与 run attempt，
> 失败（含 provenance 不满足）会写出 failure JSON。本机
> `node scripts/web-safari-smoke.mjs --self-test`
> 与 `node scripts/check-safari-evidence.mjs --self-test` 已通过。自检内置
> 无依赖 mock W3C WebDriver，完整覆盖会话、execute/sync、Ctrl+K、截图、
> DELETE 清理与会话创建失败的负向路径，并把 mock 证据送入契约校验器确认被
> 拒绝。契约校验器要求 result JSON 的 commit 绑定 `GITHUB_SHA`、时间戳有效、
> Safari 版本为数值、平台为 macOS，release/Safari、调试面/焦点/Ctrl+K
> 标记为真，并对两张截图做完整 PNG chunk/CRC、最小尺寸、宽高与 SHA-256
> 校验；还重算 ARIA 节点、release 调试面、palette、canvas 与焦点链摘要，同时
> 拒绝残留失败标记；smoke 每次启动前清理旧证据。尚未取得 macOS CI 的
> `SAFARI_SMOKE_RESULT` 与截图；Safari/macOS 仍为 `NOT RUN`，M2 与 0.14
> 发布判定不得据此勾选。
> X11 运行期尺寸 pending 已加事件序列栅栏：请求前旧 `ConfigureNotify` 仍忽略，
> 请求后夹取/忽略的真实尺寸会收口；完整 X11 crate（含 protocol_and_resize 12/12）
> 与 clippy 全绿。
> **Win32 真实微软拼音真机验收（2026-12-10，当前代码复验，NON-RELEASE）**：新增
> `scripts/win32-ime-acceptance.ps1`，在普通交互 Session 1、DPI 120、微软拼音
> `10.0.26100.9278` 下用真实鼠标点击和 `SendInput` 验证 `SoPY_Comp` 候选窗
> 可见且靠近输入框（60.9px）、预编辑不进入 UIA Value、A→B 切焦候选窗
> `1→0`、A→B→A 后预编辑为空、提交“世界”、候选跟随 `deltaX=40`、
> `Ctrl+A` 替换与 Backspace；末行 `WIN32_IME_SMOKE_OK`。
> 关键修复：微软拼音接受 `ImmNotifyIME(NI_COMPOSITIONSTR, CPS_CANCEL)`
> 但候选窗可能仍在，同 HWND 切焦还必须在 UI 线程执行 `SetFocus(NULL)` →
> `SetFocus(target)` 让 TSF 收起候选 UI，再清空框架 IME 镜像；`Table`
> 编辑单元格同步补 `ime_anchor()` 回归。生产代码不再输出 IME 组合/提交正文，
> 静态守卫阻止 `Y901_IME_TRACE` / `[y901-ime]` 回流。
> 独立审查后本轮又补了三处：`RawEvent::Ime` 带平台单调 `epoch`，runtime
> 在分发前丢弃旧世代事件；每条事件后调用 `WindowBackend::after_event`，让
> Win32 立即取消旧组合并推进世代；`SetFocus` 恢复失败保留
> `ime_focus_restore_pending`，在下一事件/帧重试，切焦同时清空旧候选坐标。
> `Table::begin_cell_edit` 会清空上一单元格的 IME 锚点，禁止新编辑复用旧坐标。
> 候选定位现在走 `try_set_composition_position`，只有
> `ImmSetCandidateWindow` 实际成功才写入 `last_ime_target`；失败会清缓存并在
> 下一帧重试，避免系统拒绝定位后永久停在旧候选坐标。
> 候选窗筛选已绑定目标窗口 PID + UI 线程，实测 `SoPY_Comp` 与
> `ime_acceptance` 同进程同线程（owner=0），不再接受全局同名窗口。针对这套
> 核心改动已重跑真机验收：10 项 checks 全 true，截图为 26,660 B / 23,268 B，
> 归档日志末行含 `WIN32_IME_SMOKE_OK`。证据
> [验收日志](evidence/cross-platform/win32-ime-acceptance-2026-12-10.log)、
> [结果 JSON](evidence/cross-platform/win32-ime-result-2026-12-10.json)、
> [预编辑截图](evidence/cross-platform/win32-ime-preedit-2026-12-10.png)、
> [提交截图](evidence/cross-platform/win32-ime-committed-2026-12-10.png)。
> 该 PASS 只覆盖单显示器 Win32 微软拼音；Web OS IME、Safari/macOS、物理
> 多显示器、完整桌面 WM 与真人读屏仍未完成，不能据此勾选 M2/M3 发布项。
> A→B 的 B 已切到专用 `ime_acceptance` 示例的第二个单行 `TextInput`
> “补充备注”；切焦后同时断言 A、B 的 UIA Value 都为空，覆盖旧组合串不落入
> 另一个文本控件的真机路径。归档 result JSON/日志/截图产生于 provenance
> 加固前，result 缺少 `provenance.head`、`worktreeDirty`、`scriptSha256`、
> `executableSha256`；严格 readiness 现在会 FAIL。发布前必须在干净树重跑
> `scripts/win32-ime-acceptance.ps1` 生成新日期证据，不能手工补旧文件。
> 环境不满足时脚本会先清理旧 PASS 产物并写 `win32-ime-skip.json`；有效证据只用于
> 标记 **BLOCKED**，缺字段/HEAD 不符仍 FAIL，也绝不会被当作 `WIN32_IME_SMOKE_OK`。
> 全量结果绑定脏工作树 `HEAD=717fddd`；测试快照为 `WORKTREE_DIRTY=187`，
> 不是发布证据。
> **本轮增量收口（2026-12-09，NON-RELEASE）**：MenuBar 现在只接受“左键在同一
> 标题按下并抬起”后打开菜单，右键/中键、跨标题拖放不再误开；切换标题会先关闭
> 旧 popup，`Esc` 与外部强制回焦会协调真实浮层状态，RPC `open` 严格拒绝
> NaN/Infinity/小数/越界索引。ContextMenu 的 `select` 同样严格校验索引并关闭
> 已打开浮层。Table 将正文与表头文字裁剪到各自列，零宽列不再绘制文字；宽列
> 校验错误占用独立下方一行，不再覆盖编辑缓冲，空间不足时仍退化为 `!`。
> 系统双击间隔现由 Win32 `GetDoubleClickTime` 与 X11 XSettings
> `Net/DoubleClickTime` 在建树后注入 `UiTree`；Table、TextInput 与 TextArea
> 的显式 `double_click_window` 优先，Web/读取失败保持 400ms 兜底。
> TextInput/TextArea 在失焦或整体换文本时会清理双击候选，三者统一按包含边界
> 比较平台窗口；新增非零平台值与控件显式覆盖的真实事件链回归。
> 聚焦验证：`y901-widgets` lib **424 passed / 1 ignored**、`text_editing`
> **16 passed**，`--all-targets`
> 全绿，fmt/clippy `-D warnings`/`git diff --check` 通过；Windows PowerShell
> 5.1 严格 Web smoke 末行 **`WEB SMOKE: PASS`**、退出码 0，证据
> [web-smoke-2026-12-09-ps51-final.log](evidence/cross-platform/web-smoke-2026-12-09-ps51-final.log)。
> 以上仍绑定脏工作树，不能作为发布证据。
> **Workbench release Web 体积门禁（2026-12-09）**：新增
> `scripts/workbench-web-build.ps1`，按 `examples/workbench/Cargo.lock` 选择
> wasm-bindgen，构建 release + `a11y` 到独立 `web/pkg-release`，去掉
> name/producers 段并检查 `bundle_budget_workbench`。2026-12-09 初次实测
> 1,413,367 B，2026-12-10 复测 **1,405,074 / 1,835,008 B**；
> `gate.ps1 -ReleaseEvidence` 已接入；默认框架 CI 的 `wasm-shaping-bundle`
> 不包含 Workbench。`workbench-web-smoke.ps1` 的 debug
> 4.6 MB 产物仍只作调试记录，不是发布体积证据；证据
> [wasm-budget-workbench-2026-12-09.log](evidence/wasm-budget-workbench-2026-12-09.log)。
> **Workbench release Web smoke（2026-12-10，NON-RELEASE）**：新增
> `workbench-release` CDP 模式，真实 Chrome 从 `index.html?profile=release`
> 加载 `web/pkg-release`，只读 `#y901-a11y` DOM / canvas / Ctrl+K。五个核心
> ARIA 节点、真实像素、单窗口工具栏不存在、命令面板打开/关闭与焦点归还均通过；
> 探针不调用 `y901_tree_probe*` / `y901_debug_*` / renderer probe，并反向断言
> devtools 导出与页面调试桥不存在。本地 `gate.ps1 -WebSmoke -ReleaseEvidence`
> 已执行 `workbench-web-smoke.ps1 -Profile release -SkipBuild`，静态守卫锁定
> release 模式与无调试面；默认框架 CI 不包含 Workbench。`gate.ps1` 会在 release
> 构建后复用同一产物执行 smoke，日志固定为
> `target/workbench-web-release-smoke.log`，PrePublish readiness 缺该 PASS
> 标记即失败。2026-12-10 已在本机实跑
> `gate.ps1 -WebSmoke -ReleaseEvidence -SkipGpu`：模板生命周期和
> `[gate] ok: Workbench release Web smoke passed` 均出现；整门禁随后仅因
> 工作树未冻结、numbers 无法绑定 `WORKTREE_DIRTY=0` 而失败，符合 NON-RELEASE
> 预期，不能升级为发布证据。debug 路径同时回归 PASS。证据
> [workbench-web-release-smoke-2026-12-10.log](evidence/cross-platform/workbench-web-release-smoke-2026-12-10.log)。
> **0.14 无障碍复测（2026-12-10，NON-RELEASE）**：当前工作树
> `scripts/a11y-smoke.ps1` 的真实 Win32/UIA 原生弹层 **9/9 PASS**，证据
> [a11y-smoke-2026-12-10.log](evidence/a11y-smoke-2026-12-10.log)。同轮首次尝试
> NVDA 音频/ASR 时桌面已锁屏（`LockApp`/`LogonUI` 存在，Tab 焦点落到
> “锁屏界面”，回环 `peak=0`、ASR 0 段），日志明确为
> `NVDA_AUDIO_SMOKE_FAILED`，不能作为读屏证据；已新增共享
> `scripts/interactive-desktop-preflight.ps1`，音频与 Web NVDA 脚本在锁屏或
> 安全桌面下会在构建、启动 NVDA/Chrome、录音前快速 `SKIP[ENV]` 并退出 0。
> 解锁后已在同一工作树重跑 **PASS**：预检为 `Default` 输入桌面，真实 NVDA
> 2026.2 驱动 36 个 UIA 后代，默认 Realtek 扬声器回环 118 s（48 kHz / 双声道，
> peak≈0.971、RMS≈0.047、`non_silent=True`），Whisper `large-v3-turbo` 在
> CUDA/float16 下识别中文 17 段（probability=1），末行
> `NVDA_AUDIO_SMOKE_OK`。证据
> [a11y-nvda-audio-windows-2026-12-10.log](evidence/cross-platform/a11y-nvda-audio-windows-2026-12-10.log)。
> 这仍是机器语音/ASR 证据，不是人耳对重音、停顿与自然度的主观验收；日志绑定
> 当前脏工作树，不能据此勾选发布项。归档日志产生于 provenance 加固前，
> 缺少 `HEAD`、`WORKTREE_DIRTY`、`SCRIPT_SHA256`、`NVDA_SHA256`、
> `DEMO_SHA256` 与 WAV `sha256`，严格 readiness 会拒绝；发布前必须在干净树
> 重跑 `scripts/nvda-a11y-audio-smoke.ps1 -Asr`，并保留 `wav=` 指向的本机 WAV
> 供 readiness 校验实际 SHA-256。环境 SKIP 现在会先清理
> 旧 PASS/WAV/ASR/证据 JSON，再写带 provenance 的 `NVDA_AUDIO_SMOKE_SKIP`。
> **X11 Openbox 自动套件（2026-12-10，NON-RELEASE）**：私有 **Xvfb + Openbox
> 3.6.1 + llvmpipe** 下 `scripts/x11-openbox-smoke.sh` 末行
> `[x11-openbox] PASS (NON-RELEASE; Xvfb + Openbox + llvmpipe)`。默认套件
> **293 passed / 0 failed / 7 ignored**，`session_runtime --ignored` **4 passed**
> （20 轮开关窗口、XID/root children 回基线、线程 45→2）。脚本默认强制独立
> Xvfb，轮询 `_NET_SUPPORTING_WM_CHECK` / `_OB_VERSION`，带 `EVIDENCE_LOG`
> 时拒绝复用现有 `DISPLAY`。产品侧修复了 X11 `set_ime()` 在安装前已收到
> FocusIn 时未同步 `ime_focused` 的缺口；测试侧改为 WM-aware 移动/缩放、
> 第二受管窗口制造真实失焦、`warp_pointer` 移动服务器指针、XDND 根坐标换算，
> 并用 panic-safe 守卫释放 XTest 按键，消除套件级联假红。证据
> [x11-openbox-2026-12-10.log](evidence/cross-platform/x11-openbox-2026-12-10.log)。
> 该证据仍是 Xvfb + Openbox + llvmpipe，**不是物理桌面或物理 GPU 验收**。
> 0.14 整体仍不可发布：自动跨浏览器矩阵已 `releasePass=true`、`skips=[]`，
> 但 synthetic DOM composition 不是真实 OS IME，WebKit 不是 Safari；
> Safari/macOS、真实 OS IME、完整桌面 WM、物理 GPU/多显示器与真人读屏未完成。
> 环境事实：`H:\backup` 当前可用；构建与临时目录仍固定在 `F:\Y901\target*`。
> **SemVer 审计（2026-12-10）**：工作区版本与全部内部 path 约束已统一为
> `0.14.0`，根/模板/Workbench 锁文件已同步。现在对 `v0.13.1` 基线运行
> `cargo semver-checks` 应识别为 pre-1.0 major change 并 exit 0；仍必须在
> 干净树实际重跑并保存日志。失败项应严格对应 0.14 已规划的
> runtime/session 枚举变体与 X11 `ConfigureNotify.sequence`。禁止用
> `--release-type major` 跳过检查或把它当发布证据。详见
> [MIGRATION_0.14.md](MIGRATION_0.14.md) §9。
> 下一步：整理 0.14 证据并评估发布候选；Windows/Linux 严格门禁只有在干净树上
> 重跑后才能作为发布证据。计划与边界见 [PLAN_0.14.0.md](PLAN_0.14.0.md)。
>
> 以下保留 0.13.1 与 0.14 M1–M3 的详细历史记录；其中关于 `H:` 未挂载、
> Inspector 旧计数和“下一步”的表述是当时快照，以本段为准。
>
> 最后更新：**2026-12-10（Asia/Shanghai）** · **`0.13.0` 与 `0.13.1` 均已发布**。
> 0.13.0 tag `v0.13.0` 指向 `ec14cf3`；0.13.1 tag `v0.13.1` 指向 `ca403f0`。
> 两个版本均为 crates.io 12/12 且未 yank，独立 consumer 与 docs.rs 12/12 均已验证；
> GitHub Release [v0.13.0](https://github.com/901548/y901/releases/tag/v0.13.0) /
> [v0.13.1](https://github.com/901548/y901/releases/tag/v0.13.1) 均已创建。
> 0.12.0 与 0.13.0 的发布记录均保留。
> **`0.13.1` 元数据热修（2026-12-08，已发布）**：0.13.0 的 crate 包在
> README 最终更新前构建，crates.io 页面仍显示 0.12.0 安装片段和
> “not published” 链接；crates.io 不允许原地修改，故以 0.13.1 重发同一份代码。
> 本版只改版本号、README/发布文档与 `Cargo.lock`，**无源码、API 或行为变化**。
> 0.13.0 的干净树证据链（代码候选 `543cb2f`，Windows/ Linux/ 性能/ 打包/ Web/
> semver/ deny 全部 `WORKTREE_DIRTY=0`）仍有效；0.13.1 已在代码候选 `01b0003`
> 上重跑 Windows 严格 gate（干净树 `7bbf409`，`GATE OK`）与 Linux 15 步
> （干净树 `4faa752`），readiness exit 0，crates.io 12/12 已发布，README
> 已确认修复，consumer 与 docs.rs 12/12 通过。
> 真实输入法候选窗、物理跨显示器与真人读屏仍是手工项。
> **0.14 M1 原生 Inspector 证据（2026-12-09，工作树未提交/未推送；核心验收完成，未发布）**：
> `Options::debug_probe(probe)` + `Options::inspector(InspectorOptions)` 控制面、
> 默认 `F12`/`Esc`/`F12` 开关、方向键/PageUp/PageDown/Home/End 浏览和滚轮滚动已落盘。
> 最近帧时间线已加入 p99、最慢帧、慢帧标红、阶段三态、阶段占比和最近 action
> 脱敏摘要；边界修复已完成：关闭态无分配、Close/SessionEnd 复位、打开强制
> 后端采样并在关闭后恢复 probe 原值。相关验证 `y901-runtime` lib **127 passed**
> （feature 组整包 **172 passed**）、`inspector_overlay` **1 passed**。最终回归
> 矩阵 14/14 PASS（exit 0）：UI **477 passed/23 ignored**、shell lib **24**、Win32
> **174 passed/2 ignored**、X11 **35**。Inspector 是业务树之外的后端 overlay，
> 不进入命中/焦点/无障碍树；打开时消费业务输入，关闭后零遍历。
> Win32 真实窗口视觉 smoke 原文
> **`NATIVE INSPECTOR SMOKE: PASS`**：open delta **28.47%**（mean **10.89**）、
> close delta **0.00%**；F2 生成的诊断包 JSON 通过 schema/privacy 断言。Inspector
> header 的 `Export JSON` 按钮与 F2 共用同一导出请求，点击不改变节点选择；
> `native_inspector` 示例 sink 同时写临时文件并复制系统剪贴板。Win32 软后端、D3D11
> 与 X11 GPU/CPU 已接线。X11 真实 Xvfb 的 CPU 与 llvmpipe GPU 两条路径均
> **PASS**：open AE **231735 / 231836**，close AE **0**；证据
> `artifacts/x11-inspector-20261209-084745-final/`。这是 Xvfb + llvmpipe，不是真实
> 完整桌面 WM 或物理 GPU 验收。
> Web parity：`bundle_from_snapshot_json` 共享 allowlist；`devtools` 导出
> `y901_debug_bundle` / `y901_debug_bundle_for`，生产 wasm 不导出；`debug.html`
> copy/download 已改脱敏包。真实 Chrome smoke **28 阶段 PASS**，bundle 断言
> schema/privacy/secret 全部 PASS。生产 Web 四包 `default=1,000,367 B` /
> `a11y=1,223,037 B` / `shaping=1,718,369 B` / `webgl=1,074,122 B`，预算与
> 无 debug 导出断言通过。Inspector 的 `Export JSON` 按钮只发出脱敏导出请求，
> 写文件/剪贴板/上报仍由应用 sink 决定；示例 sink 已接入系统剪贴板。
> M1 桌面与 Web 核心验收已完成；完整桌面 WM/
> 物理 GPU/真人读屏和完整 release gate（GPU skip 问题）仍未完成，保持**未发布**。
> 环境事实（当时快照）：`H:` 曾未挂载；当前 `H:\backup` 已可用。新增
> `crates/y901-shell/examples/native_inspector.rs`、视觉 smoke
> `scripts/native-inspector-smoke.ps1`，文档入口为
> [win32-debug.md](runbooks/win32-debug.md) 与
> [examples/README.md](../examples/README.md)。本轮未 commit、未 push，也未把 M1
> 标记为完成。
> **0.14 M2 Web 门禁证据（2026-12-09，工作树未提交/未推送；NON-RELEASE）**：
> Chrome perf 强制基线 **PASS**；自动跨浏览器矩阵已 `releasePass=true`、`skips=[]`：
> Chrome `158.0.8127.91`（系统 channel）、Firefox `159.0`、WebKit `27.2`
> MiniBrowser 均真实启动 9 阶段、0 FAIL，`editable.composition`、
> `editable-textarea.composition` 由 DOM `CompositionEvent` 合成验证，
> `fullscreen.no-gesture` 在 `navigator.userActivation.isActive=false` 后验证。
> synthetic DOM composition 不是真实 OS IME；WebKit 不是 Safari/macOS；
> 真实 IME、Safari 与物理 GPU 未完成，M2 仍不可发布。
> 新增 `www/perf.html`、`scripts/web-perf.ps1`、`docs/runbooks/web-perf.md`；
> Chrome `158` headless、`dpr=1`、`visibility=visible`、`900 samples`。最终数字：
> 800×600 2D `3.40/3.50/4.00 ms`、800×600 WebGL `0.20/0.30/0.60 ms`、
> 1920×1080 2D `10.30/11.30/11.60 ms`、1920×1080 WebGL
> `0.20/0.30/0.80 ms`；`powershell.exe` 5.1 实跑 `-Enforce` 退出码 **0**，
> `overall_status=PASS`，四组均 `budget_within=true`。脚本为 UTF-8 BOM，
> 兼容 Windows PowerShell 5.1；默认模式仍为 `COLLECTED`。WebGL 是 GPU
> 异步工作耗时，不能直接等同真实帧率。`gate.ps1 -WebPerf` 已作为 opt-in
> 接入，默认关闭，失败会显式 `FAIL`；静态守卫 5 条覆盖 opt-in、Web smoke
> 后执行、强制矩阵参数、完整日志与退出码传播。边界：headless、仅 Chrome
> 自动性能、WebGL
> 软件渲染会被拒绝、Firefox/Safari 未纳入 perf 门禁；长帧计数与比例已导出
> （`long_frames` / `long_frame_ratio_ppm` / `max_frame.slowest_stage`），
> `p50=0` 含无工作 rAF。M2 仍不标发布。
> 本轮未 commit、未 push。
> **0.14 M3 空 initial 会话 API（2026-12-09，工作树未提交/未推送；NON-RELEASE）**：
> `PlatformRuntime` 新增对象安全的 `run_session_with_handle`；
> Win32/X11 旧 `run_session(Vec::new())` 仍为 no-op，其他后端仍为 unsupported；
> 新入口即使 `initial` 为空也进入协调器，
> 并在初始窗口请求提交后调用一次 `on_ready`。回调必须同步提交 `open` 或
> `quit`，禁止在回调内等待 `Opened` / `OpenFailed`（会自锁）；否则空会话会在
> 回调返回后排空已入队请求并立即正常结束，不依赖异步 open 保活。Win32/X11 已接线，
> Web 保留专用 unsupported 文本，`RuntimeInitError` 保留初始化错误。
> 会话收尾已拆分临时 open gate 与最终 closed：drain 中重开 gate 后才发布
> `Opened`，`close`/`focus`/`quit` 不再被临时 gate 拒绝；callback panic 经
> `catch_unwind` 收口并关闭已启动窗口，`exited`/`finish` 统一消费 JoinHandle
> 的 `Ok(Err)`、panic 与错误文本。事件队列上限为 256，满时丢弃最旧事件，累计
> 丢弃量通过 `SessionHandle::dropped_events()` 查询；`Ended` 在所有窗口退出后
> 恰好一次，`error = None` 表示正常结束，`Some` 汇总窗口/会话错误；
> `CloseVetoed` 只表示 Host 否决关闭且窗口仍存活。callback panic 路径
> 向仍存活窗口发送内部 `Abort`：Abort 不调用 `Host::on_close_request`、不可否决、
> 不产生 `CloseVetoed`，只执行确定性收尾并以 `Closed`/`Ended` 收口。
> 验证：Win32 新入口真实双窗口测试 **1 passed**（命中 `Opened`、`Closed` 与
> 恰好一次 `Ended`），`y901-runtime session --lib` **19 passed**、
> runtime lib **70 passed**、`window_session_contract` **9 passed**；
> runtime/shell check、Win32/X11 tests check、runtime clippy `-D warnings`、
> wasm Web check 与 `cargo fmt --check` 均通过。X11 新入口本机无 X 会话，
> 仅完成测试目标编译检查，不把编译通过写成真实 X11 验收。
> **M2 核心会话 API**：`y901-runtime::session` 已定义
> `WindowId` / `SessionHandle` / `WindowRequest` / `SessionEvent` /
> `SessionError` 与协调器，`PlatformRuntime::run_session`、
> `run_loop_with_session` 已落盘，Web 明确 unsupported；Win32/X11 的
> `run_session`/`request_focus`、平台会话测试、`y901-shell` 重导出和
> `multi_window` 会话示例也已进入工作树，设计见
> [design/multi-window-session.md](design/multi-window-session.md)。
> **已验证**：M2 隔离候选 `de38732` 已通过完整双平台门禁。Win32
> `native_popup_win32` 24 passed（含双窗口焦点、旧弹层迟到 IME END、弹层自身
> `WM_DPICHANGED`）；X11 `real_window` 72 passed / 2 ignored，
> `session_runtime --ignored` 3 passed（20 轮 open/close 每轮验证主窗 + 原生
> 弹层 XID、root children、grab）。Windows `GATE OK`：2191/101/269，
> include-ignored 2292；Linux 15/15 步 `EXIT_0`、`SKIP_COUNT=0`：2126/44/269。
> 两份证据均绑定 `HEAD=de38732` / `WORKTREE_DIRTY=0`。
> **M3 产品组件**：`CommandPalette` 15、`ToastQueue` 18、`DatePicker` 23、
> 可编辑 `Table` 60 条聚焦测试通过；四个组件已从根级与 `y901::prelude` 导出，
> 综合示例为 `cargo run -p y901-shell --example product_components`。
> DatePicker 已改为按需 Tick，Toast 空队列不再拦截底层点击。
> **M4 工作树验收完成**：`examples/workbench` 独立工程只直接依赖 `y901`
> 公开 API；桌面三窗口 `run_session`、Web 单窗口降级，组合四个产品组件。
> 独立 manifest 上 fmt、9/9 单测、clippy 与 wasm32 check 已通过；Linux Xvfb
> 三个真实 X11 窗口、Workbench Web smoke、完整 Web smoke 均 PASS；文档与
> gate/CI 接入已完成；Windows 三窗口视觉/交互走查已完成。不打 tag、不发布
> 0.13。
> **CommandPalette Web ARIA 已修**：dialog 下改为虚拟 textbox 查询框 +
> listbox，option 嵌在 listbox，`aria-activedescendant` 由 listbox 承载；
> workbench `a11y` feature 与真实 Chrome DOM 断言已接入。
> 后续：① 真实输入法、物理跨显示器与真人读屏硬件验收；② 0.13 发布准备
> （tag 已本地创建，release 尚未开始）。
> 跨窗口拖放只有平台级 HWND/XDND 语义，不做进程内 payload；合成 IME/DPI
> 消息不等于真实输入法或物理跨显示器验收。
> 计划见 [PLAN_0.14.0.md](PLAN_0.14.0.md)。
> 交接人：上一轮 agent · 交接对象：接手的你
> **这份文档是唯一入口**：读完它 + 跑完 §4 的前四条命令（第⑤条跨浏览器为可选），
> 你就掌握了全部当前情况。

---

## 1. 一页速览（数字都是实测，不是声称）

| 项 | 当前值 | 证据 |
|---|---|---|
| 版本 | **`0.13.0`、`0.13.1` 与 `0.14.0` 均已发布**（0.14.0 tag `v0.14.0` 指向 `9ef3b952`；0.13.1 tag `v0.13.1` 指向 `ca403f0`；三版 crates.io 均 12/12）。0.12.0 历史发布（候选 A `be8634e`、证据/tag 提交 B `923b917`、tag object `3924ccad`） | `Cargo.toml`、`Cargo.lock`、crates.io API |
| `0.14.0` 发布结果 | `PUBLISH: OK（0.14.0）`；12/12 crate 均为 `0.14.0` / `yanked=false`；docs.rs 12/12、独立 consumer、tag CI `49120936385` 与 Safari `49120936300/1` 均通过。已知问题：0.14.0 包内 README 在发布前冻结，页面仍写 0.13.1 为最新；源码 README 已修正，需 patch 版本刷新 | [publish](evidence/publish-v0.14.0-2026-12-14.log)、[registry](evidence/crates-io-v0.14.0-2026-12-14.log)、[docs.rs](evidence/docsrs-v0.14.0-2026-12-14.log)、[consumer](evidence/downstream-consumer-v0.14.0-2026-12-14.log)、[GitHub Release](evidence/github-release-v0.14.0-2026-12-14.log)、[CI](evidence/ci-49120936385-2026-12-14.log)、[Safari](evidence/cross-platform/safari-web-evidence-v0.14.0-2026-12-14.log) |
| `0.13.1` 版本准备 | workspace version、全部内部 path 依赖 pin、主 `Cargo.lock`、模板 manifest/lock/README 已统一为 **`0.13.1`**；只改元数据，不改源码/API/行为 | [RELEASE_NOTES_v0.13.1.md](RELEASE_NOTES_v0.13.1.md)、`scripts/check-version-consistency.ps1` |
| `0.11.0` 发布完成 | 工作区版本与内部依赖 pin 均为 **`0.11.0`**；A..B 只包含 `docs/` 和根 README 变化；tag `v0.11.0` 指向 B 并已推送；真实发布最终输出 `PUBLISH: OK（0.11.0）` | `Cargo.toml`、`Cargo.lock`、`git diff --name-only 5d0e91f..60a2be5`、[RELEASE_NOTES_v0.11.0.md](RELEASE_NOTES_v0.11.0.md) |
| 发布证据（0.13.0） | `PUBLISH: OK（0.13.0）`；12/12 crate 均为 `0.13.0` / `yanked=false`；独立 consumer 从 registry 编译通过；docs.rs 12/12 页面 HTTP 200；发布 CI 11/11；GitHub Release 已创建。包内 README 旧版由 0.13.1 修复 | [publish](evidence/publish-v0.13.0-2026-12-08.log)、[crates.io](evidence/crates-io-v0.13.0-2026-12-08.log)、[consumer](evidence/downstream-consumer-v0.13.0-2026-12-08.log)、[docs.rs](evidence/docsrs-v0.13.0-2026-12-08.log)、[CI](evidence/ci-ec14cf3-2026-12-08.log)、[GitHub Release](evidence/github-release-v0.13.1-2026-12-08.log) |
| 发布证据（0.13.1） | `PUBLISH: OK（0.13.1）`；12/12 crate 均为 `0.13.1` / `yanked=false`；crates.io README 已显示 0.13.1 安装片段；独立 consumer 编译通过；docs.rs 12/12 页面 HTTP 200 且 `All builds succeeded`；readiness exit 0；GitHub Release 已创建 | [publish](evidence/publish-v0.13.1-2026-12-08.log)、[crates.io](evidence/crates-io-v0.13.1-2026-12-08.log)、[README](evidence/crates-io-readme-v0.13.1-2026-12-08.log)、[consumer](evidence/downstream-consumer-v0.13.1-2026-12-08.log)、[docs.rs](evidence/docsrs-v0.13.1-2026-12-08.log)、[readiness](evidence/release-readiness-v0.13.1-2026-12-08.log)、[GitHub Release](evidence/github-release-v0.13.1-2026-12-08.log) |
| 构建产物 / 临时目录 | **只写 `F:\Y901\target*`**：`CARGO_TARGET_DIR=F:\Y901\target`、`TEMP=TMP=F:\Y901\target\tmp`。历史误落到 `C:\Y901-target`（23,758 files / 5.28 GiB）与 `D:\Y901-target`（47,134 files / 13.01 GiB）的产物，迁移日志记录当时已移到 `H:\backup\Y901-target-C` / `H:\backup\Y901-target-D`；2026-12-06 曾复核 `H:` 不可用，**2026-12-09 复核 `H:\backup` 已可用**。不要再扫描或迁移其他盘 | `docs/evidence/disk-migration-2026-12-06.log` |
| Windows 测试 | **2797 passed / 0 failed / 101 ignored / 271 targets**（0.14 干净候选树）；inventory **233 binaries / 2888 tests**；`numbers.txt` 绑定 `HEAD=20970c7` / `WORKTREE_DIRTY=0` | `docs/evidence/numbers.txt`、`docs/evidence/test-inventory.txt` |
| `--include-ignored` 全量 | **2898 passed / 0 failed / 271 targets**（`ignored=0`；0.14 干净候选树）；计数证据绑定 `HEAD=8f064ce` / `WORKTREE_DIRTY=0` | `docs/evidence/numbers.txt` |
| Linux（X11 真 X 服务器 + workspace clippy） | **0.14 干净候选树（2026-12-13，`HEAD=b64cb5c`，`WORKTREE_DIRTY=0`；Xvfb + llvmpipe 直接全量 workspace 测试）**：全量 **2715 passed / 48 ignored / 271 targets**（`real_window` **76 + 2 ignored**；workspace clippy 0 warning）；`scripts/linux-verify.sh` **16/16 步 `EXIT_0` / `LINUX VERIFY: OK`**，`SKIP_COUNT=0`。证据 `docs/evidence/linux-numbers.txt`、`docs/evidence/cross-platform/linux-verify-2026-12-13.log` |
| Linux/Web M4 参考应用（2026-12-08 工作树） | **PASS**：Xvfb 下三个真实 X11 窗口（1080x720 / 460x320 / 460x420，首帧约 265.8 / 359.8 / 410.1 ms，SoftBackend + MIT-SHM，截图非黑屏）；Workbench Web smoke 的 `paletteOpenedByCtrlK` / `paletteClosedByCtrlK` 均为 true；完整 Web smoke 末行 `WEB SMOKE: PASS`，WebGL wasm 1,133,829 / 1,245,184 B | [Linux 日志](evidence/cross-platform/workbench-linux-xvfb-2026-12-08.log)、[截图](evidence/cross-platform/workbench-linux-xvfb-2026-12-08.png)、[Workbench Web](evidence/cross-platform/workbench-web-smoke-2026-12-08.log)、[完整 Web](evidence/cross-platform/web-smoke-2026-12-08.log) |
| CommandPalette Web ARIA（2026-12-08，`34213a9`） | **PASS**：workbench 开启 `a11y` feature 后，真实 Chrome DOM 为 `dialog > textbox#search + listbox#listbox > option`；`listboxParent=workbench.palette`、`dialogActive=""`、`listboxActive=…#item0`、`directOptions=0`、`listboxOptions=4`；main CI `47985615631` **11/11 全绿** | [浏览器证据](evidence/cross-platform/workbench-web-smoke-2026-12-08-palette-aria.log)、[CI 证据](evidence/ci-34213a9-2026-12-08.log) |
| Win32 UIA 原生弹层（0.12 当前 HEAD） | **9/9 PASS**：真实窗口串行验证几何/输入/焦点、独立 UIA 根与 Action 回派、挂载失败保留原生表面、surface-local bounds、三层 z-order/IME、键盘路由、IME 锚点延迟、外部销毁重建与整栈回退；日志带 `HEAD=3c5fec7` / `WORKTREE_DIRTY=0` | `docs/evidence/a11y-smoke-2026-12-07.log` |
| 0.11.0 平台证据 | **Windows / Linux / Win32 UIA / cargo-deny 全部 PASS**：Windows 2162/97/266、include-ignored 2259；Linux 2102/40/266（15 步全 0）；Win32 原生弹层 UIA 9/9；`cargo deny check` 使用缓存 advisory 镜像完成，结果为 `advisories ok`。所有平台证据均标 `HEAD=5d0e91f` / `WORKTREE_DIRTY=0` | `docs/evidence/numbers-v0.11.0-release-snapshot.txt`、`linux-numbers.txt`、`a11y-smoke-2026-12-06.log`、`cross-platform/linux-verify-2026-12-06-release.log`、`cargo-deny-online-v0.11.0-2026-12-06.log` |
| 0.14 M2 Web 自动矩阵（2026-12-09，NON-RELEASE） | **`releasePass=true`、`skips=[]`；M2 仍不可发布**：Chrome **158.0.8127.91**（系统 channel）、Firefox **159.0**、WebKit **27.2** MiniBrowser 均真实启动 **9 阶段、0 FAIL**；两个 composition 阶段用 DOM `CompositionEvent` 合成验证，`fullscreen.no-gesture` 在 `navigator.userActivation.isActive=false` 后验证。WebKit 不是 Safari/macOS，synthetic composition 不是真实 OS IME；Safari、真实 IME、物理 GPU 与手工验收行仍未完成。 | [跨浏览器日志](evidence/cross-platform/web-cross-browser-2026-12-09.log) |
| 0.14 M2 Web 矩阵/perf 初轮（2026-12-09，NON-RELEASE，历史） | **Chrome perf 强制基线 PASS；跨浏览器 `releasePass` 仍为 `false`（3 个已知 SKIP）；M2 不可发布**：Chrome **158.0.8127.91**（系统 channel）、Firefox **159.0**、WebKit **27.2** MiniBrowser 均真实启动 **9 阶段、0 FAIL、3 个共同 SKIP**（`editable.composition`、`editable-textarea.composition`、`fullscreen.no-gesture`）；三端 JSON 为 `INCOMPLETE`。Chrome **158** headless、`dpr=1`、`visibility=visible`、**900 samples**，最终 p95/p99/max：800×600 2D **3.40/3.50/4.00 ms**、800×600 WebGL **0.20/0.30/0.60 ms**、1920×1080 2D **10.30/11.30/11.60 ms**、1920×1080 WebGL **0.20/0.30/0.80 ms**；`powershell.exe` 5.1 `-Enforce` 退出码 **0**、`overall_status=PASS`、四组 `budget_within=true`。`gate.ps1 -WebPerf` 已接入为 opt-in（默认关闭、失败显式 FAIL），静态守卫 5 条通过。脚本 UTF-8 BOM，兼容 Windows PowerShell 5.1；默认 `COLLECTED`。WebGL 为 GPU 异步工作耗时，非真实帧率。WebKit 不是 Safari；真实 IME、Safari/macOS 与物理 GPU 未完成。 | 本地 `target/web-cross-browser-matrix-final.log`、`target/web-cross-browser-skips.txt`；矩阵为历史 **900 样本 `-Enforce`** 结果，当前 `target/web-perf/summary.json` 已复测为 **600 帧 `COLLECTED`**（长帧字段已采集），不作为该表证据；入口 [web.md](runbooks/web.md)、[web-perf.md](runbooks/web-perf.md) |
| Web 跨浏览器（历史，2026-12-07） | **Firefox 159.0 与 WebKit 27.2 均 PASS（2026-12-07 复跑）**：真实交互、Tab/ARIA、ARIA 节点激活、多行 TextArea 代理追加/换行/全选替换/焦点往返、Fullscreen、多实例、实验性可编辑镜像单/双实例与多行 TextArea 阶段，以及 WebGL2 场景丢失/恢复；WebKit 系统剪贴板双向回环 PASS，但仍是 Windows MiniBrowser，不等于 Safari/macOS 验收。**`web-cross-browser-2026-12-07-editable.log` 是 NON-RELEASE 旧日志：composition=SKIP，裸 PASS 不作发布证据；发布口径看 textarea 日志且 `releasePass=false`。** | `docs/evidence/cross-platform/web-cross-browser-2026-12-07-editable-textarea.log`、`web-cross-browser-2026-12-07-editable.log`、`web-cross-browser-2026-12-06-ime-b2.log` |
| Web 跨浏览器出货路径（历史，2026-12-08，NON-RELEASE） | Firefox **159.0** 与 WebKit **27.2** 的默认/a11y/WebGL2 路径全部阶段执行完成：交互、剪贴板往返、Tab/ARIA、ARIA 激活、多行 TextArea 代理、多实例与 WebGL2 丢失/恢复均 PASS。唯一 SKIP 是 Playwright 无法模拟的 `fullscreen.no-gesture`；脚本输出 **`PASS (NON-RELEASE; skipped optional stages)`**，JSON `releasePass=false`。WebKit 是 Windows MiniBrowser，不是 Safari/macOS。 | [跨浏览器日志](evidence/cross-platform/web-cross-browser-2026-12-08-0.13-quality.log) |
| Workbench Web 单窗口复测（2026-12-08，NON-RELEASE） | **PASS**：真实 Chrome 中 canvas 像素、必需语义节点、单窗口工具栏不存在、Ctrl+K 打开/关闭与焦点归还、CommandPalette `dialog > textbox + listbox > option` ARIA 全部通过。wasm32 debug 产物 + wasm-pack 回退，不是 release 体积证据。 | [Workbench Web](evidence/cross-platform/workbench-web-smoke-2026-12-08-0.13-quality.log) |
| Web 完整 Chrome smoke | **0.12 最终复跑 PASS（2026-12-07）**：日志含完整构建/绑定与全部浏览器阶段，末行 `WEB SMOKE: PASS`；敏感 IME 样例改为长度字段，日志扫描无 `STALE_IME_SECRET_901` / `hunter2` / `multiline-secret-42` / `second-line-9`。CDP 探针显式置前目标页并关闭后台节流，HiDPI 首次超时会重开浏览器复测；ARIA 稳定节点 reconcile、拓扑/内容恢复、同 id IME 抢占拒绝、真实触摸 pointer、文件拖放隐私、Web Tick、Fullscreen、WebGL2、剪贴板降级、开发者调试快照、多实例隔离全部保持 | `docs/evidence/cross-platform/web-smoke-2026-12-07-ci-stability-fix.log`、`web-smoke-2026-12-07-final.log`、`web-smoke-2026-12-07-aria-reconcile.log` |
| Web IME B1 + B2 | **单行与多行非敏感全文/选区代理已接线（2026-12-06，工作树）**：B1 隐藏 `<input>` 维护单行 value + UTF-16 selection；B2 隐藏 `<textarea>` 维护多行全文/选区、组字、换行与全选替换，切焦时先迁焦点再隐藏旧代理。AltGr `admin → admin@`，IME `admin → admin你 → admin你你`（5/5→6/6→7/7）；多行 `第一行\n第二行` 组字 `ni → 你`、换行、`Ctrl+A`、替换 `替换\n完成` 均通过。Chrome AXTree 直接确认多行代理值/`multiline`/焦点；Firefox/WebKit 也通过 DOM 编辑与代理往返。敏感字段与非文本焦点仍不进入全文代理 | `docs/evidence/ime-b2-focused-2026-12-06.log`、`docs/evidence/ime-b2-axtree-2026-12-06.log`、`docs/evidence/cross-platform/web-smoke-2026-12-06-ime-b2-axtree.log`、`docs/evidence/cross-platform/web-cross-browser-2026-12-06-ime-b2.log` |
| Web ARIA 文本镜像 M5-A（2026-12-06） | **PASS**：textbox 镜像声明 `aria-readonly=false`、多行声明 `aria-multiline=true`（禁用控件 readonly=true）；真实 Chrome AXTree 同时断言镜像 `textbox/备注/multiline=true/readonly=false/focused=false` 与原生代理 `focused=true`，证明镜像只声明语义、不抢焦点。Chrome 会把镜像 `div role=textbox` 的 AX value 换行折叠为空格，完整正文仍以原生 `<textarea>` 为准。**不是** `contenteditable` 镜像 | `docs/evidence/cross-platform/web-smoke-2026-12-06-mirror-editable-semantics.log` |
| Web ARIA 稳定节点 reconcile（2026-12-07，工作树） | **PASS**：ARIA 镜像改为 scoped DOM id 节点池，语义变化时复用节点、清理旧属性、按需重排/增删，不再清空整棵内容层。真实 Chrome 保存元素对象引用，断言邮箱/表格/行节点在焦点切换、表格选中变化、容器/内容层篡改恢复、单行删除 + 行序颠倒后仍是同一 DOM 对象且顺序复原；旧 `data-y901-focused` 删除、`aria-selected` 转移正确。同指纹帧用根身份 + 节点计数发现单节点丢失。**不启用** `contenteditable`，真实焦点与 IME 协议不变 | `docs/evidence/cross-platform/web-smoke-2026-12-07-aria-reconcile.log` |
| Web 可编辑 ARIA 镜像 M5-B（2026-12-07，本地候选） | **实验 PASS**：feature `web-editable-mirror`（默认关闭）让一个非敏感、启用、未只读、声明 `set_text` 的单行 `TextInput` 或多行 `TextArea` 由 `contenteditable="plaintext-only"` 镜像持有唯一真实焦点；密码和不兼容焦点仍回退隐藏原生代理。真实 Chrome 覆盖单行 ASCII/Backspace/Unicode/真实 composition/Enter 禁换行，多行 Enter 单换行/尾随换行继续输入/composition/全选替换，单/多行镜像切换、合法 U+200B 保留、敏感值零泄漏、DOM 篡改恢复与 `dispose()` 清理；真实外部 `Ctrl+V` 只插入一次，框架 `Ctrl+Z` / `Ctrl+Y` 撤销/重做通过，CRLF/U+2028/U+2029 在剪贴板边界归一化为 LF；Firefox 159 / WebKit 27.2 也通过单/双实例与多行 DOM 编辑阶段（跨引擎真实 IME composition 仍缺）。真实 NVDA 2026.2 对多行镜像完成“键入后正文/AX 变化 + UIA `SetFocus()` 后播报新值”双断言，末行 `NVDA_WEB_MIRROR_SMOKE_OK`。默认 Web smoke 同步复跑 PASS | `docs/evidence/cross-platform/web-smoke-2026-12-07-final.log`、`web-smoke-2026-12-07-editable-textarea.log`、`web-cross-browser-2026-12-07-editable-textarea.log`、`a11y-nvda-web-mirror-2026-12-07.log` |
| Web NVDA 机器语音（2026-12-06 / 2026-12-07） | **PASS**：默认隐藏代理路径末行 `NVDA_WEB_SMOKE_OK`；2026-12-07 用 UIA 实际鼠标点击把 OS 焦点送入网页内容，再以真实 `NVDA+Tab` 读回“备注 / 编辑框 / 多行 / 当前值：替换 完成”（尾段 `替换\n`）。实验镜像 `-Mirror` 路径另经 CDP 键入 `第一行\n第二行nvda镜`、Chrome UIA 对“备注”真实 `SetFocus()`、只读 CDP 回读与 NVDA “镜”播报，末行 `NVDA_WEB_MIRROR_SMOKE_OK`。**不是**人耳主观听感、Safari/macOS 或真实 OS 输入法候选窗验收 | `docs/evidence/cross-platform/a11y-nvda-web-2026-12-07.log`、`a11y-nvda-web-mirror-2026-12-07.log`、`a11y-nvda-web-2026-12-06.log`、`a11y-nvda-web-run-2026-12-06.log` |
| Web 调试面（2026-12-06 最终树） | **调试专项 PASS**：`debug.html` 的 UI actionTrace（默认关、容量 128、开关/清空）、旧 `hostEvents.trace` 脱敏、`EVENT_SECRET_901` / `COMMAND_SECRET_901` 零泄漏；真实 Chrome CDP 断言 2 条 action、0 payload-like detail；额外字段被“只接受参数”拒绝；模板生命周期 smoke PASS（quit 后 registry=0、rAF 停止、IME 桥删除、canvas 保留） | `docs/evidence/cross-platform/web-debug-action-trace-browser-2026-12-06-strict.log`、`web-smoke-2026-12-06-final.log`、`web-template-smoke-2026-12-06-final.log` |
| 门禁 `scripts/gate.ps1` | **发布树全量 `GATE OK`**：2162 passed / 0 failed / 97 ignored / 266 targets，inventory 230/2250，clippy 0 warning，像素哈希未变，wasm release artefact 502,069 B，missing_docs 0，rustdoc clean，cargo audit 0 vulnerabilities（7 条允许 warning）；修复了 Web IME 契约的 11 项缺失字段文档。B 上严格 readiness 接受 A 的 HEAD-bound 证据，A..B 无代码路径变化 | `docs/evidence/gate-m5a-2026-12-06-current2.log`、`docs/evidence/cargo-deny-online-v0.11.0-2026-12-06.log`、`docs/evidence/release-readiness-v0.11.0-2026-12-07.log` |
| 发布就绪（最终 B） | **PASS，无 FAIL / BLOCKED**：fmt、版本一致性、semver、HEAD 绑定数字证据、全量 gate、严格 Web smoke、模板生命周期 smoke、12/12 packaging、cargo deny、semver-checks（基线 `v0.10.0`）、凭据、干净树、annotated tag、UIA/AT-SPI 与 NVDA 机器证据、Linux 15 步验收均通过。仅两项 SKIP：`PrePublish` 模式下的 crates.io 上传检查（随后由真实发布完成）和人耳主观听感 | `docs/evidence/release-readiness-v0.11.0-2026-12-07.log`；较早的 `release-readiness-2026-12-06.log` 仅作历史失败记录 |
| wasm release 体积 | 2026-12-06 M5-A 后 release 构建：`www/pkg` **1,210,753 / 1,310,720 B**、`www/pkg-a11y` **1,433,796 / 1,572,864 B**、`www/pkg-shaping` **1,873,569 / 2,097,152 B**、`www/pkg-webgl` **1,302,167 / 1,310,720 B**，`[wasm-budget] PASS`（WebGL 只剩约 8.5 KiB，后续新增 WebGL 代码需先瘦身）。门禁用的 `y901-backend-web` 产物仍是另一套口径，两者不得混写 | `docs/evidence/wasm-budgets-2026-12-06-m5a.log`、gate 的 wasm 步骤 / `scripts/web-build.ps1` / `docs/evidence/wasm-size-budget.txt` |
| 像素哈希 | `0xF7455CCE7781A864` @ `400x220`（**未变**） | `docs/evidence/hash-baseline.txt` |
| 发布结果 | **`0.13.0` 已发布**（tag `v0.13.0` 指向 `ec14cf3`；12/12 crate 在 crates.io 为 `0.13.0` 且未 yank）；独立 consumer 与 docs.rs 12/12 验证通过；发布提交 CI `48052302386` 全绿；GitHub Release 已创建。已知缺陷：包内 README 仍是 0.12.0 安装片段，0.13.1 修复 | `docs/evidence/publish-v0.13.0-2026-12-08.log`、`docs/evidence/crates-io-v0.13.0-2026-12-08.log`、`docs/evidence/downstream-consumer-v0.13.0-2026-12-08.log`、`docs/evidence/docsrs-v0.13.0-2026-12-08.log`、`docs/evidence/ci-ec14cf3-2026-12-08.log`、`docs/evidence/github-release-v0.13.1-2026-12-08.log` |
| 0.13 M0（2026-12-07，候选 `460ff36`） | **契约清债完成**：`set_focus -> Result<(), FocusError>`；`AtlasDelta` 统一图集提交，D3D11 原生与 `RenderBackend::present(Frame)` 共用上传计划；零宽字符 cell/measure/draw/shaped 均 0 推进；shaped `y_offset` 从字体 Y-up 翻转为屏幕 Y-down。全量 Windows 门禁通过（2179/97/266，include-ignored 2276，inventory 230/2267，fmt/clippy/missing_docs/rustdoc/doc-links 全绿） | [numbers.txt](evidence/numbers.txt)、[PLAN_0.13.0.md](PLAN_0.13.0.md)、[MIGRATION_0.13.md](MIGRATION_0.13.md)、[glyph-atlas-contract.md](design/glyph-atlas-contract.md) |
| 0.13 M1 第一刀（2026-12-07，候选 `e2abcec`） | **性能门禁扩展**：`perf-gate.ps1 -Only frame` 复用 1080p 子脚本的 Strict 预算/JSON，`exit 2` 归环境/dependency；`tree_ops_bench` 为 10k/50k 的命中、512 步焦点、语义快照与 revision 快照提供独立墙钟预算；release wasm-bindgen 去掉 name/producers 段，WebGL bundle **1,306,673 → 1,133,002 B**，预算降到 **1,245,184 B** 并在 `web-smoke` 中硬门禁。完整 60 帧 D3D11/Soft 与默认性能门禁均 PASS；计数 2179/98/267，include-ignored 2277，inventory 231/2268 | `target/perf-gate-summary.json`、[tree_ops_bench.rs](../crates/y901-ui/tests/tree_ops_bench.rs)、[wasm-size-budget.txt](evidence/wasm-size-budget.txt)、[numbers.txt](evidence/numbers.txt) |
| 0.13 M1 收口（2026-12-07，工作树） | **9/9 默认门禁 PASS**：frame JSON schema v2 新增 static（`Skipped`/damage 0），60 帧 × 3 轮 Strict（D3D11 full/partial p95 8.05–8.43 / 8.09–8.34 ms；Soft full 5.15–7.57 ms / partial 0.056–0.127 ms；最大相对波动 4.57% / 33.47%，亚毫秒用 500 µs 绝对抖动）；shaped/bidi 五场景 p95 1.375 / 1.248 ms、measure 0.182 µs；atlas schema v3 112 帧 110 批 / 422 更新 / 2,595,604 B / reset 0 / 热集重光栅化 0。四个脚本 SelfTest 全 PASS | [perf-gate](evidence/performance/perf-gate-2026-12-07-m1-final.log)、[frame 三轮](evidence/performance/perf-frame-1080p-2026-12-07-m1-3rounds.log)、[stability](evidence/performance/perf-frame-1080p-2026-12-07-m1-3rounds-stability.json)、[shaped](evidence/performance/perf-shaping-2026-12-07-m1.log)、[atlas](evidence/performance/perf-atlas-2026-12-07-m1.log) |
| 0.13 M2 隔离候选（2026-12-08，`de38732`） | **X11 grab/XID + Win32 焦点/IME/DPI + 双平台门禁**：主 grab 改为帧边界 Ungrab+Sync、冲突退避恢复；Win32 会话聚焦优先当前弹层，IME 按来源 HWND + epoch 隔离，弹层处理自己的 `WM_DPICHANGED`。X11 `real_window` 72/2、`session_runtime --ignored` 3/0；Win32 `native_popup_win32` 24/0、`--lib` 164/2。Windows 完整门禁 `GATE OK`（2191/101/269，include-ignored 2292，inventory 232/2283）；Linux 15/15 `EXIT_0`、`SKIP_COUNT=0`（2126/44/269）。两份证据均绑定 `HEAD=de38732` / `WORKTREE_DIRTY=0` | [numbers.txt](evidence/numbers.txt)、[linux-numbers.txt](evidence/linux-numbers.txt)、[test-inventory.txt](evidence/test-inventory.txt)、[Linux 15 步日志](evidence/cross-platform/linux-verify-2026-12-08-m2-isolation.log)、[design/multi-window-session.md](design/multi-window-session.md) |
| 0.13 M3 产品组件（2026-12-08，候选 `9c3435d`，历史） | **四个主组件 + 综合示例**：CommandPalette 15、ToastQueue 18、DatePicker 23、可编辑 Table 60 条聚焦测试通过；Windows 干净树 2269/101/269、include-ignored 2370；Linux 15/15 步 2204/44/269；根级/facade prelude 导出已接入；DatePicker 仅按需 Tick，Toast 空队列不拦截点击。综合示例 `cargo run -p y901-shell --example product_components` 编译通过。M3 已推送（最终 `6a65d1d`，CI `47964110529` 全绿）；Web 复测已由 M4 轮完整 smoke 补做 | `crates/y901-widgets/src/{command_palette,toast,date_picker,table}.rs`、`crates/y901-shell/examples/product_components.rs`、[PLAN_0.13.0.md](PLAN_0.13.0.md) |
| 0.13 M4 参考应用（2026-12-08，`0c7c97f`） | **独立 workbench 工程**：只直接依赖 `y901` 公开 API；桌面三窗口 `run_session`，Web 单窗口；CommandPalette + 可编辑 Table + Toast + FormField/TextInput/DatePicker；共享模型，检查器仅 `Host::idle` 轮询。独立 manifest 上 fmt、9/9 单测、clippy `-D warnings`、wasm32 check 通过；Linux Xvfb 三窗口与 Workbench Web smoke 通过；完整 Web smoke PASS；gate/CI 已接入并推送，main CI `47978202142` **11/11 全绿**。**Windows 三窗口视觉/交互走查已完成**；真实输入法/物理跨显示器/真人读屏仍为手工项。不打 tag、不发布 0.13 | [examples/workbench](../examples/workbench/README.md)、[CI 证据](evidence/ci-0c7c97f-2026-12-08.log)、上述 Linux/Web 证据 |
| Windows 三窗口视觉/交互走查（2026-12-08，工作树） | **PASS**：Windows 11 build 26200 / 125% DPI 下三个窗口标题栏、排版与交互正常；命令面板、空名称校验、保存任务、F1 聚焦、关闭/重开检查器、偏好开关与检查器同步均通过。走查发现标题栏空白的 `WM_NCCREATE` 缺陷并修复，新增 `window_caption_uses_options_title` 回归；后端 lib **165 passed / 2 ignored** | [走查证据](evidence/cross-platform/workbench-windows-visual-2026-12-08.log)、[主窗口截图](evidence/cross-platform/workbench-windows-main-2026-12-08.png)、[命令面板截图](evidence/cross-platform/workbench-windows-palette-2026-12-08.png) |
| `0.12.0` 发布执行 | **已完成**：候选提交、证据提交、annotated tag、crates.io 上传、下游 consumer、docs.rs 与 GitHub Release 验证均完成 | `be8634e`、`923b917`、`v0.12.0`、上述发布证据 |
| `0.11.0` 历史发布结果 | **`0.11.0` 已发布**（候选代码提交 A `5d0e91f`、证据提交/tag B `60a2be5`、tag object `f2f6e40`；12/12 crate 在 crates.io 为 `0.11.0` 且未 yank；[GitHub Release](https://github.com/901548/y901/releases/tag/v0.11.0)）；严格 readiness 无 FAIL / BLOCKED；独立 consumer 与 docs.rs 验证通过 | `docs/evidence/publish-v0.11.0-2026-12-07.log`、`docs/evidence/crates-io-v0.11.0-2026-12-07.log`、`docs/evidence/github-release-v0.11.0-2026-12-07.log`、`docs/evidence/downstream-consumer-v0.11.0-2026-12-07.log`、`docs/evidence/docsrs-v0.11.0-2026-12-07.log`、`docs/evidence/release-readiness-v0.11.0-2026-12-07.log` |
| 打包检查 | **12/12 crate 可打包（2026-12-06 当前树复跑）**；`y901-extras` 19 files / 195.3 KiB（压缩 60.6 KiB） | `docs/evidence/packaging-m5a-2026-12-06.log` |
| 事件派发分配 | 键盘 / 悬停 / 空白处 / 有焦点 MouseMove 均 **0.00 次/事件**（100 节点树，1000 次） | `docs/evidence/perf-dispatch-alloc-zero-2026-12-02.log`（814 B） |
| 文本绘制分配 | `draw_char` 80×24 **0 次分配**；真实 `TerminalWidget` 整帧 **0 次分配**；2k→8k 折行分配 **68→226 次**，保持线性 | `docs/evidence/text-alloc-2026-12-06.log`、`docs/evidence/terminal-render-alloc-2026-12-06.log` | <!-- counts-exempt -->
| 光标命中 | 10k 叶子 `cursor_at` **6.7µs avg / 6.5µs p50 / 7.1µs p95**（优化前 39.0µs）；浮层遮挡与祖先链回归通过 | `docs/evidence/perf-cursor-popup-chain-2026-12-02.log`（460 B） |
| TextArea 大文档 | 20k 逻辑行 / 60,001 可视行，全量重排三轮中位数 **4.3653ms**（首轮 6.5257ms，再降 33.1%）；行定位 16–18ns | `docs/evidence/perf-textarea-large-document-final2-2026-12-03.log` |
| 软渲染文字 | sized 整屏：无裁剪 **1.362ms → 0.920ms（−32.5%）**，带裁剪 **1.365ms → 0.924ms（−32.3%）**；shaped **32.880ms → 1.044ms（−96.8%，31.5×）** / **33.525ms → 1.051ms（−96.9%，31.9×）**；单次 shaped 度量 **0.259ms → 0.067µs（约 3,800×）** | `docs/evidence/perf-soft-text-glyphcache-2026-12-03-run1..5.log`、`perf-shaped-text-glyphcache-2026-12-03-run1..5.log`、`perf-shaped-measure-*-single-2026-12-03-runs.log` |
| Win32 原生弹层 | 实验性首切片：默认窗口内 Overlay 不变；最上层非模态越界浮层使用 owner-owned、不抢焦点、无重复无障碍 HWND 的独立表面，鼠标回灌同一棵树，失焦关闭，失败回退；开启动画一致，真实 `ComboBox` 越界项可点击回写 | `docs/evidence/native-popup-win32-2026-12-03.log` |
| X11 原生弹层 | 实验性：最上层非模态越界浮层使用独立 `override-redirect` 窗口、独立 X11 连接与软光栅器；打开后同时 `GrabPointer` + `GrabKeyboard`，弹层内外鼠标与按键都回灌同一棵树；按键复用主窗口 keymap / IME / repeat，弹层 Esc 不触发全屏退出；两路抓取冲突各自按 100ms→2s 退避重试、外部释放后自动恢复，关闭时先释放键盘与指针；主窗口失焦关闭，失败回退窗口内 Overlay；仍无独立键盘焦点与独立无障碍窗口 | `docs/evidence/cross-platform/linux-x11-native-popup-keyboard-2026-12-04.log`、`docs/evidence/cross-platform/linux-verify-listview-filter-2026-12-04.log` |
| 工作区 / 远端 | **0.13.0、0.13.1 与 0.14.0 已发布**：tag `v0.14.0` 指向 `9ef3b952`，tag `v0.13.1` 指向 `ca403f0`；历史 tag 均保持不动 | `git log`、`git status`、`git rev-list -n1 v0.14.0` |
| GitHub CI（2026-12-07） | **发布提交 `923b917` 的运行 `47808493716` 全绿（11/11 job）**；此前候选 `3c5fec7` 的运行 `47800292132` 也全绿。Windows gate 在无硬件 GPU 的托管 runner 上按 `-SkipGpu` 判为 CI 成功但不可作硬件 GPU 证据，本机严格门禁为 `GATE OK`。 | [CI run](https://github.com/901548/y901/actions/runs/47808493716)、[发布提交 CI 证据](evidence/ci-923b917-2026-12-07.log) |
| GitHub CI（2026-12-08，0.13 M4） | **`0c7c97f` 的运行 `47978202142` 全绿（11/11 job）**：Windows gate 使用 `-SkipGpu -WebSmoke`，覆盖 workbench fmt/tests/clippy/wasm check 与严格 Web smoke；Linux job 的 `Reference app workbench` 步骤单独执行 workbench tests/clippy。托管 Windows runner 无硬件 GPU，因此仍以本机 `GATE OK` 作为 GPU 证据。 | [CI run](https://github.com/901548/y901/actions/runs/47978202142)、[CI 证据](evidence/ci-0c7c97f-2026-12-08.log) |
| GitHub CI（2026-12-08，CommandPalette ARIA） | **`34213a9` 的运行 `47985615631` 全绿（11/11 job）**：`web ARIA mirror` job 的 wasm32 + `a11y` 检查通过；Windows gate 覆盖 CommandPalette ARIA 单测、严格 Web smoke 与 workbench Web ARIA DOM 断言；Linux job 的 workbench 步骤通过。托管 runner 的 Windows gate 仍为 `-SkipGpu`，硬件 GPU 证据以本机 `GATE OK` 为准。 | [CI run](https://github.com/901548/y901/actions/runs/47985615631)、[CI 证据](evidence/ci-34213a9-2026-12-08.log) |
| 本机严格门禁（2026-12-08，0.13.0 发布候选 `543cb2f`，干净树 `8b67733`） | **`GATE OK`**：`-ReleaseEvidence` + 未传 `-SkipGpu`，`shaped_d3d` 实际通过；`-WebSmoke` 真实 Chrome、数值类型自检、模板生命周期与 `-A11ySmoke` 的 Win32 UIA 9/9 全过；2305/101/269，inventory 232/2397，clippy 0 warning，audit 0 vulnerabilities。证据绑定 `WORKTREE_DIRTY=0`。 | [门禁日志](evidence/gate-543cb2f-web-a11y-2026-12-08.log) |
| 本机严格门禁（2026-12-08，0.13.1 元数据热修 `01b0003`，干净树 `7bbf409`） | **`GATE OK`**：`-ReleaseEvidence -Online -WebSmoke -A11ySmoke`，未传 `-SkipGpu`；`shaped_d3d` 实际通过，真实 Chrome Web smoke、模板生命周期、Win32 UIA 9/9、workbench 9/9、clippy 0 warning、audit 0 vulnerabilities。`WORKTREE_DIRTY=0`。 | [门禁日志](evidence/gate-0.13.1-2026-12-08.log)、[UIA 日志](evidence/a11y-smoke-2026-12-08-0.13.1.log) |
| 0.13 收尾性能门禁（2026-12-08，干净树 `4010784`） | **PASS**：默认 `perf-gate.ps1 -Offline` **9/9**；1080p 帧 D3D11/Soft 各 **60 帧 × 3 轮 Strict** 全过，跨轮最大 spread **2.46% / 23.09%**（阈值 100%），static 两后端均 60/60 Skipped。 | [perf-gate](evidence/performance/perf-gate-2026-12-08-0.13-release.log)、[summary](evidence/performance/perf-gate-summary-2026-12-08-0.13-release.json)、[frame 三轮](evidence/performance/perf-frame-1080p-2026-12-08-0.13-release.log)、[stability](evidence/performance/perf-frame-1080p-2026-12-08-0.13-release-stability.json) |
| Perf gate 无 GPU 误红修复（2026-12-08） | **已修复并验证**：定时 run `48079733414` 的 `render_stats（D3D11）` 在无硬件 GPU 的 runner 上实际走了跳过路径，但只写标记文件、stderr 没有 `SKIP[GPU]`，被误判为无测量 JSON。测试现同时打印标准 `SKIP[GPU]`；`perf-gate.ps1 -SkipGpu` 只在显式允许时记 `skipped`（exit 2、`releaseReady=false`），`perf.yml` 仅接受纯 GPU skip 的 exit 2。手动 run `48083550132` 在无 GPU runner 上成功：1 项 SKIP、其余 8 项 PASS；main CI `48083529810` 11/11 全绿。 | [修复证据](evidence/perf-gate-skip-fix-2026-12-08.log)、[Perf CI](evidence/ci-perf-gate-48083550132-2026-12-08.log)、[summary](evidence/performance/perf-gate-summary-48083550132-2026-12-08.json)、[main CI](evidence/ci-69cea1c-2026-12-08.log)、[失败 run](https://github.com/901548/y901/actions/runs/48079733414) |
| 0.13 收尾 Web release 体积（2026-12-08，干净树 `519b247`） | **PASS**：四个 release bundle 同次构建并独立复查预算——`www/pkg` **1,062,110 / 1,310,720 B**、`pkg-a11y` **1,265,277 / 1,572,864 B**、`pkg-shaping` **1,779,497 / 2,097,152 B**、`pkg-webgl` **1,133,851 / 1,245,184 B**；`[wasm-budget] OK`。 | [Web release 构建与预算](evidence/wasm-budgets-2026-12-08-0.13-release.log) |
| 0.13 收尾打包预检（2026-12-08，干净树 `eab29f5`） | **PASS**：`check-packaging.ps1` 按依赖顺序验证 **12/12** crate 均可打包；未上传 crates.io。 | [打包预检](evidence/packaging-0.13-release-2026-12-08.log) |
| 0.13 收尾 API 兼容性（2026-12-08，干净树 `4c556de`） | **PASS**：`cargo semver-checks check-release --workspace --baseline-rev v0.12.0` exit 0；**196 checks / 196 pass / 57 skip**，输出 `no semver update required`。 | [semver-checks](evidence/semver-checks-v0.12.0-2026-12-08-0.13-release.log) |
| 0.13 收尾依赖策略（2026-12-08，干净树 `4c556de`） | **PASS（在线模式）**：GitHub 443 当时不可达；通过 git `url.insteadOf` 把规范 RustSec URL 映射到本地 `cargo-audit` 缓存（commit `c12b32d`，2026-12-08 09:22 +0100），`cargo deny check` 输出 `advisories ok, bans ok, licenses ok, sources ok`。未伪造或跳过 advisory 数据。 | [cargo-deny 在线镜像](evidence/cargo-deny-online-mirror-2026-12-08-0.13-release.log) |
| GitHub CI（2026-12-08，Win32 标题栏修复） | **`81bdd93` 的运行 `47995000432` 全绿（11/11 job）**：Windows gate、Linux Xvfb/workbench、Web ARIA、wasm shaping、cargo-deny 与 semver 检查全部成功。托管 Windows runner 仍为 `-SkipGpu`；硬件 GPU 证据以本机严格门禁为准。 | [CI run](https://github.com/901548/y901/actions/runs/47995000432)、[CI 证据](evidence/ci-81bdd93-2026-12-08.log) |

> **0.12.0 发布完成（2026-12-07）**：crates.io 12/12、docs.rs 12/12、独立
> consumer 与 GitHub Release 均已验证；发布提交 CI `47808493716` 全绿。
> 发布记录见 [CRATES_IO.md](CRATES_IO.md)，最终说明见
> [RELEASE_NOTES_v0.12.0.md](RELEASE_NOTES_v0.12.0.md)。
>
> **0.11.0 历史发布完成（2026-12-07）**：crates.io 12/12、docs.rs 12/12、独立
> consumer 与 GitHub Release 均已验证；严格 readiness 无 FAIL / BLOCKED。
> RustSec 在线抓取受 GitHub 间歇重置影响时，使用本机缓存镜像
> `F:\Y901\target\RustSec-advisory-db.git`
> （commit `7720381ba9643c278c87f0a39c94c5e129d1522d`，缓存于 2026-12-05）
> 和一次性 `GIT_CONFIG_COUNT` URL 映射完成检查，未修改全局 Git 配置。
> 发布记录见 [CRATES_IO.md](CRATES_IO.md)，最终说明见
> [RELEASE_NOTES_v0.11.0.md](RELEASE_NOTES_v0.11.0.md)。

> **计数口径**：Windows 0.13.0 发布候选为 **2305/101/269**（include-ignored 2406，
> inventory 232/2397；`numbers.txt` 绑定 `HEAD=543cb2f` / `WORKTREE_DIRTY=0`）；
> Linux 干净树全量为 2230/44/269（15/15、`SKIP_COUNT=0`；绑定
> `HEAD=cf800c0` / `WORKTREE_DIRTY=0`）；M3 干净树 `894507f` 的 2204/44/269 是历史快照。
> M4 Linux 三窗口 Xvfb 参考应用验收不能与 Linux 全量计数混写；
> Web 完整 smoke 已在 M4 工作树 PASS。
> 0.12.0 历史冻结快照为 Windows **2165 passed / 97 ignored / 266 targets**、
> `--include-ignored` **2262 passed**、Linux **2105 passed / 40 ignored / 266 targets**；
> 见 [`numbers-v0.12.0-release-snapshot.txt`](evidence/numbers-v0.12.0-release-snapshot.txt)。
> 0.11.0 历史冻结快照为 Windows **2162 passed / 97 ignored / 266 targets**、
> `--include-ignored` **2259 passed**、Linux **2102 passed / 40 ignored / 266 targets**；
> 见 [`numbers-v0.11.0-release-snapshot.txt`](evidence/numbers-v0.11.0-release-snapshot.txt)。
> 旧 0.11 规划稿里的 1878/243 不再作为 tag 或 crates.io 发布记录。<!-- counts-exempt -->

> SKIP 留痕：Windows 用 `%TEMP%\y901-test-skips.txt`，X11 用 `target/skip-count.txt`；
> 完整 `--include-ignored` 轮必须 `SKIP=0`，否则不能作为发布证据。
>
> **Linux 证据戳**：`check-release-readiness.ps1 -RequireReady` 只接受同时含
> `HEAD=<代码候选提交>`、`WORKTREE_DIRTY=0`、全部 15 个 `EXIT_*=0` 且末行
> `LINUX VERIFY: OK` 的日志。发布使用
> [linux-verify-2026-12-06-release.log](evidence/cross-platform/linux-verify-2026-12-06-release.log)，
> 带 `HEAD=5d0e91f` / `WORKTREE_DIRTY=0`。较早的脏树 m5a 日志仅作历史记录，
> 不再作为 `v0.11.0` 发布证据。
>
> **发布证据顺序（0.11 起）**：证据文件无法包含“包含它自己的 commit
> hash”。发布因此拆成候选提交 `A` 和证据提交 `B`：证据在 `A` 的干净工作树
> 上生成（`HEAD=A` / `WORKTREE_DIRTY=0`），`B` 只提交 `docs/` 与根 README
> 变化，tag 指向 `B`。readiness 只在 `A` 是 `B` 的祖先且 `A..B` 不含任何
> 代码路径变化时接受该证据；详见 `docs/CRATES_IO.md` §1.1。

**一句话结论**：Web 现在已有真实鼠标点击、可打印字符、Backspace、焦点隔离、CDP
单/双指触摸指针、真实 Ctrl+C/V 双向剪贴板回环、IME 组字/提交、
`keydown/repeat/keyup`、文件拖放元数据、隐藏 ARIA 镜像的 Chrome AXTree
验收，以及不碰原生 role 的 IME 焦点代理；B1/B2 起非敏感 `TextInput` 与 `TextArea`
的隐藏 IME 还会同步全文与选区（单行 input / 多行 textarea），密码与非文本焦点
仍保持空 value；多行代理的 Chrome AXTree 已直接断言 role/name/value/
`multiline`/focused，Firefox/WebKit 也通过了 DOM 编辑与 input/textarea 往返。
真实 NVDA 2026.2 也已对真实非 headless Chrome 中的多行代理产生语音事件，
实际播报“备注 / 编辑框 / 多行 / 当前值”和“切换目标 / tail”，脚本末行
`NVDA_WEB_SMOKE_OK`；这仍是机器语音事件，不是人耳主观听感。
同一轮 M5-A 还给镜像 textbox 补了 `aria-readonly=false` 与多行
`aria-multiline=true`，并用 Chrome AXTree 证明镜像 `focused=false`、真实焦点
仍在原生代理；镜像 AX value 的换行会被 Chrome 折叠为空格，完整正文仍以原生
`<textarea>` 为准。
2026-12-07 的 M5-B 实验进一步让**一个合格的单行非敏感 `TextInput` 或多行
`TextArea`** 改由镜像持有唯一焦点：`contenteditable="plaintext-only"`、
DOM Range → UTF-16 → Y901 UTF-8 grapheme 字节选区，单行拒绝 Enter，多行
Enter 只产生一个框架换行；真实 composition、全选替换、单/多行切换与 DOM
篡改恢复均已通过真实 Chrome。多行尾随换行使用带
`data-y901-tail-sentinel="1"` 标记的 U+200B 哨兵，只剥离生成的那一个，
用户合法输入的内部或末尾 U+200B 不丢失。密码与不兼容焦点仍回退隐藏原生代理；
该 feature 默认关闭，不进入发布 wasm 体积矩阵。真实外部 `Ctrl+V` 只插入一次，
框架 `Ctrl+Z` / `Ctrl+Y` 撤销/重做通过，CRLF/U+2028/U+2029 在剪贴板边界统一为
LF。Firefox/WebKit 的 DOM 编辑阶段已在 2026-12-07 补齐；真实 NVDA 镜像路径已由
“正文变化 + 播报”机器双断言验证。跨引擎真实 IME composition、跨引擎真实剪贴板、
Safari/macOS 与真人读屏器走查仍缺。
镜像节点还支持由容器委托
`click` 激活对应的真实控件，`treeitem` 在一次默认激活中额外完成
`expand` / `collapse`（其他角色不会二次切换），三浏览器均验证命令只发一次且
焦点仍留在 IME 桥；语义树 action 在派发前按 `ActionSpec` 校验参数，缺参或错类型
不会产生命令。桌面三端的按键释放/长按语义也已贯通。
`TextInput` 与 `TextArea` 都有真实的密码模式，隐藏 DOM / AXTree 验收覆盖单行与
多行敏感值；Tab / Shift+Tab 已在真实 Chrome 中完成框架内焦点遍历验收。
表格、TreeView、ListView、Tabs、ComboBox、MenuBar 与 ContextMenu / Dialog 的
方向键 / Enter / Esc 路径也已验证活动项、焦点代理、状态行与 AX 关系同步。
完整 workspace 与全量真实 Chrome smoke 均绿（含 Fullscreen API、可选 WebGL2
实例化场景、空闲零 GPU 提交、`WEBGL_lose_context` 丢失/恢复），
Firefox / WebKit 的可选 Playwright 矩阵也已跑通真实输入、Tab/ARIA、多实例与
WebGL2 恢复；2026-12-06 B2 复跑还通过多行 TextArea 代理，Windows WebKit
MiniBrowser 本次外写系统剪贴板也为 PASS（仍不等于 Safari/macOS 验收）。
Web 已改为保留帧缓冲：局部脏区先清屏再只重绘相交节点，上屏前在 BGRA 上比较、
只转换并上传真实变化矩形（静态帧零绘制、零通道转换），
真实 Chrome smoke 的 WebGL2/2D 截图改用有界像素比较（单通道容差 2、
显著差异 ≤3%），因为 GPU SDF/gamma 抗锯齿与 CPU 光栅存在合理边缘差异；
**v0.8 Web 改动已随 `0.8.0` 发布；12 个 crate 均未 yank，tag 与 GitHub Release
已推送，下游可从 crates.io 拉包编译**。
实机 NVDA 播报已从 `speech.speak` 日志推进到“默认扬声器回环 + ASR”；
人耳主观听感（重音/停顿/自然度）
不在本轮机器证据范围内，也没有被冒充为 PASS。

### 2026-12-06 Web IME B2 多行 TextArea 全文/选区代理（工作树）

- 多行、非敏感、声明 `set_text` 的 `TextArea` 使用独立隐藏
  `<textarea id="y901-ime-multiline">`（实例 id 追加 `-multiline`）。帧末按当前
  控件切换活动代理：单行走 `y901-ime`，多行走 textarea；写入完整正文与
  UTF-16 选区，组字期间暂停回写。`ime_proxy_snapshot()` 返回
  `ProxyKind::Input` / `TextArea`，敏感字段继续拒绝全文代理。
- 切焦顺序固定为“先把焦点迁到新代理，再给旧代理写 `aria-hidden=true`”；
  反过来 Chrome 会拒绝隐藏仍持有真实焦点的旧代理。`aria.rs` 同时给 input 和
  textarea 写焦点代理属性，读屏器读取实际获得焦点的那个节点。
- 修复真实 smoke 抓到的回归：textarea 焦点代理的 `note_focus_proxy()` 会在 input
  聚焦期间把“曾持有焦点”清零，导致外部删除 IME 节点后焦点不再恢复。现拆为
  `note_textarea_focus_proxy()`：只在 textarea 自身是 activeElement 时置 true，
  从不置 false；清理仍由单行 input 负责。`a11y-form` 删除/替换节点后的
  `activeElement`、代理属性与 live region 恢复断言重新通过。
- 真实 Chrome：`第一行\n第二行`（UTF-16 7/7）→ 组字 `ni` 时正文不变、
  preedit=`ni`、textarea 9/9 → 提交 `你` 后 `第一行\n第二行你`（8/8）→ 插换行
  9/9 → `Ctrl+A` 全选 0–9 → 替换 `替换\n完成`（5/5）→ 切到 `after-in` 时
  `activeElement=y901-ime`、textarea 隐藏 → 切回 `note-in` 时
  `activeElement=y901-ime-multiline`、input 隐藏且正文保留。
- Chrome AXTree 以 `DOM.describeNode` 的 `backendNodeId` 定位
  `#y901-ime-multiline`：初始和替换后都是 `role=textbox`、`name=备注`、
  `ignored=false`、`multiline=true`、`focused=true`，`value` 分别为
  `第一行\n第二行` 与 `替换\n完成`；证明多行代理在浏览器无障碍树中暴露完整正文。
- Playwright Firefox 159.0 / WebKit 27.2 新增 TextArea 阶段并均 PASS：初始代理
  7/7、追加文本、Enter 换行、`Ctrl+A` 0–9、替换 `替换\n完成`（5/5），以及
  `y901-ime` ↔ `y901-ime-multiline` 的焦点/隐藏/正文保留断言。Playwright 不模拟
  真实 OS 输入法候选窗，因此真实组字仍以 Chrome CDP 为准。
- 定向 Web **103** + binding **9**、UI **189**、Widgets **271** 无失败；
  Web backend / shell clippy `-D warnings`、`cargo fmt --all -- --check`、
  Node/PowerShell 语法检查全部通过；完整真实 Chrome smoke `PASS`；模板生命周期
  smoke `PASS`（`imeGone=True imeMultilineGone=True canvasStayed=True`，并修复
  `web-template-smoke.ps1` 首次编译时被 cargo stderr 中止的问题）。inventory
  **230 binaries / 2246 tests**。证据
  [`ime-b2-focused-2026-12-06.log`](evidence/ime-b2-focused-2026-12-06.log)、
  [`ime-b2-axtree-2026-12-06.log`](evidence/ime-b2-axtree-2026-12-06.log)、
  [`web-smoke-2026-12-06-ime-b2-axtree.log`](evidence/cross-platform/web-smoke-2026-12-06-ime-b2-axtree.log)、
  [`web-cross-browser-2026-12-06-ime-b2.log`](evidence/cross-platform/web-cross-browser-2026-12-06-ime-b2.log)、
  [`web-template-smoke-2026-12-06-ime-b2.log`](evidence/web-template-smoke-2026-12-06-ime-b2.log)、
  [`test-inventory-check-2026-12-06-ime-b2.log`](evidence/test-inventory-check-2026-12-06-ime-b2.log)。<!-- counts-exempt -->
- **B2 仍是原生隐藏 IME 代理，不是可编辑 ARIA 镜像**；敏感字段继续走
  `type=password` 单行代理。Firefox/WebKit 的 DOM 编辑与代理切换已验收；真人
  读屏器与真实 OS 输入法候选窗仍未验收。

### 2026-12-07 Web M5-B 镜像粘贴与框架撤销/重做（工作树）

- 真实 `Ctrl+V` 的 `paste` 事件和 `clipboardData` 已到达框架；失败点是实验
  表单/多行验收页没有给 `TextInput` / `TextArea` 注入
  `WidgetClipboard::system()`，仍使用 `NullClipboard`。两页现已共享系统剪贴板
  适配器，单行与多行输入都能从同步 `paste` 缓存插入一次。
- 多行外部 `text/plain` 在 Windows 上以 CRLF 到达，原先会把 `\r\n` 直接插入
  控件。`web_clipboard::store_pasted` 现在把 CRLF / CR / U+2028 / U+2029 统一为
  LF，新增 `paste_normalizes_platform_line_endings` 回归；控件缓冲区继续只使用
  `\n`。
- `scripts/web-cdp-probe.mjs` 用页面外临时 textarea + 真实 `Ctrl+C` 种子系统
  剪贴板，再聚焦镜像发真实 `Ctrl+V`。单行断言
  `全选替换 → 全选替换PASTE-901 → Ctrl+Z → Ctrl+Y`；多行断言含换行文本只插入
  一次，镜像 DOM、光标与 Chrome AX value 同步，并完成同一组框架撤销/重做。
- release 实验 bundle `1,481,906 B`；完整 smoke 末行
  `WEB EDITABLE MIRROR SMOKE: PASS`，证据
  [`web-smoke-2026-12-07-editable-clipboard-undo.log`](evidence/cross-platform/web-smoke-2026-12-07-editable-clipboard-undo.log)。
  默认 `scripts/web-smoke.ps1` 同步复跑末行 `WEB SMOKE: PASS`，证据
  [`web-smoke-2026-12-07-default-clipboard-normalize.log`](evidence/cross-platform/web-smoke-2026-12-07-default-clipboard-normalize.log)，
  确认剪贴板换行归一化没有影响隐藏原生代理路径。
  这是 Chrome/CDP 的真实浏览器剪贴板回环与框架快捷键栈，不是 Firefox/WebKit
  真实剪贴板、真实 OS 输入法候选窗或真人读屏器走查。
- 工作树未 commit / tag / push / publish。

### 2026-12-07 Web M5-B 多行 TextArea 与跨浏览器可编辑镜像阶段（工作树）

- `scripts/web-cross-browser.ps1` 默认增建 `web-editable-mirror` 到
  `www/pkg-a11y-editable`，新增 `-SkipEditableMirror` 与
  `--editable-mirror=0/1`；`-SkipBuild` 时同时校验实验包。
- `scripts/web-playwright-smoke.mjs` 新增单实例 `editable` 与双实例
  `editable-multi` 阶段。单实例断言 `plaintext-only` textbox 焦点、owner、
  两个原生代理隐藏且 value 为空，覆盖 ASCII、Backspace、Unicode `insertText`、
  Enter 拒绝换行、Ctrl+A 全选替换、密码回退 `type=password` 零泄漏和
  `dispose()` 清理。双实例断言同一时刻只有一个可编辑 owner、左右 owner 不同、
  文本隔离、right 销毁后 left 重新进入并继续输入。
- 多行阶段打开 `www/textarea-editable.html`：镜像显式写
  `aria-multiline=true`、`white-space:pre-wrap`，初始 `第一行\n第二行`；
  覆盖 ASCII、Backspace、Enter 只产生一个换行且新行继续输入、真实
  composition `ni → 你`、`Ctrl+A` 替换 `替换\n完成`、切到单行
  `aria-multiline=false` 后 Enter 拒绝、切回多行保持正文与换行、`dispose()`
  清理。多行尾随换行使用 U+200B caret 哨兵，并用
  `data-y901-tail-sentinel="1"` 只标记/剥离生成的末尾哨兵；真实 U+200B
  输入可保留。
- Firefox **159.0** 与 Playwright WebKit **27.2** 均 PASS；单实例
  `abc → ab → ab你 → 全选替换`，双实例 `adminL/adminR`、owner
  `y901-left-1` / `y901-right-2`、right 销毁后 left `adminLK`。多行阶段
  两端通过 DOM 编辑、Enter 单换行、尾随换行后继续输入、全选替换与恢复。
- Playwright 没有跨引擎真实 IME composition / 预编辑原语，因此该子项明确
  `SKIP`，真实组字继续由 Chrome/CDP 的 `Input.imeSetComposition` 覆盖；不能把
  `insertText` 冒充真实组字。Windows WebKit 仍是 MiniBrowser，不等于
  Safari/macOS。
- 证据
  [`web-cross-browser-2026-12-07-editable-textarea.log`](evidence/cross-platform/web-cross-browser-2026-12-07-editable-textarea.log)、
  [`web-cross-browser-2026-12-07-editable.log`](evidence/cross-platform/web-cross-browser-2026-12-07-editable.log)。
  实验 release wasm 为 `1,479,839 B`；实验产物仍不进入 release budget。
  工作树未 commit / tag / push / publish。

### 2026-12-07 Web M5-B 单行可编辑镜像基础（工作树）

- 新增 `web-editable-mirror` feature gate（依赖 `a11y`），默认关闭：
  `y901-backend-web` 增加 `ProxyKind::Mirror` 与
  `src/editable_mirror.rs`，`y901-shell` 增加
  `y901_start_a11y_editable()`；独立构建为 `www/pkg-a11y-editable`，
  不进入 `web-build.ps1` 的默认 release budget。
- 资格严格限制为：当前焦点是非敏感、启用、未只读、单行、声明 `set_text`
  的 textbox。进入时镜像写 `contenteditable="plaintext-only"`、
  `tabindex="-1"`、关闭拼写/自动更正/自动大写，并写
  `data-y901-editable-owner`；两个隐藏原生代理 `aria-hidden` 且 value 清空。
  离开时先把焦点迁回对应原生代理（或密码代理），再清理镜像属性。
- 输入用 DOM Range 读取扁平化 UTF-16 选区，吸附到 Y901 的 UTF-8 grapheme
  字节边界并形成 `PendingImeEdit`，下一帧交给 `set_text_selection`。框架写回
  前后暂停/恢复内容 `MutationObserver`；`beforeinput` 拒绝浏览器原生换行插入、
  `insertFromPaste` / `insertFromDrop`、格式化与浏览器原生 history，保持单行纯
  文本。纯文本 `Ctrl+V` 由 window `paste` 同步缓存单独接管；真实镜像粘贴与
  框架撤销/重做已由上方章节补齐。
- 真实 Chrome：`abc → ab（Backspace）→ ab你（Unicode）→ ab你你（真实
  composition `ni` 提交“你”）→ 全选替换`；Enter 不产生换行；电话字段仍可
  镜像聚焦；密码回到 `#y901-ime type=password`、代理 value 为空、镜像/AXTree
  无明文。同数量克隆替换、纯重排、文本/伪节点/ARIA 属性注入、单节点删除与
  内容层清空都恢复同一 DOM 节点；`dispose()` 移除镜像属性、ARIA 容器与
  隐藏 input/textarea。
- 双实例用 `www/multi-editable.html` + `a11y-editable-multi` 验证：同一时刻
  只有一个镜像节点带 `contenteditable`，left/right owner token 不同，输入与
  隐藏代理互不串台；销毁 right 时先断开内容 `MutationObserver` 再拆 DOM，
  避免排队回调晚于闭包释放，随后 left 可重新聚焦镜像并继续输入。
- 验证：`cargo test -p y901-backend-web --offline --features a11y`、
  `--features web-editable-mirror`、clippy `-D warnings`、backend/shell
  wasm32 feature check、`node --check`、开发与 release 口径
  `scripts/web-editable-smoke.ps1`（单实例 + 双实例）均 PASS；随后完整
  `scripts/web-smoke.ps1` 默认隐藏原生代理路径末行 `WEB SMOKE: PASS`。证据
  [`web-smoke-2026-12-07-editable-mirror.log`](evidence/cross-platform/web-smoke-2026-12-07-editable-mirror.log)、
  [`web-smoke-2026-12-07-full.log`](evidence/cross-platform/web-smoke-2026-12-07-full.log)。
- **边界**：本节记录最初单行切片；多行 `TextArea` 已由上方章节补齐。
  Chrome/Firefox/WebKit 的 DOM 编辑已验证，但跨引擎真实 IME composition
  只在 Chrome/CDP 验过；真实 NVDA 镜像机器双断言已由上方 2026-12-07 章节补齐。
  真实 Chrome 镜像粘贴与框架撤销/重做已由上方章节补齐；人耳听感、镜像内
  拖放、跨引擎真实剪贴板与真实 OS 输入法候选窗仍未验收。
  默认发布路径仍是隐藏原生 IME 代理。工作树未 commit / tag / push / publish。

### 2026-12-07 Web ARIA 镜像稳定节点 reconcile（工作树）

- `y901-backend-web::aria` 新增 scoped DOM id → `Element` 节点池。语义指纹
  变化时只复用/更新节点，删除消失属性与节点，仅在实际重排时移动子节点；
  live region 继续独立于语义内容。
- 本节当时只完成稳定节点前置，尚未启用 `contenteditable`；后续 M5-B 单行
  实验已由上一节接通。默认路径仍使用隐藏原生 `<input>` / `<textarea>` 代理。
- 真实 Chrome 在 `a11y-form` 中保存节点对象引用并断言：焦点切换、表格选中
  变化、ARIA 容器/内容层被删除再恢复、删除单个表格行并颠倒行序后，邮箱/
  表格/行节点仍是同一 DOM 对象，行顺序也恢复；旧 `data-y901-focused` 被删除，
  `aria-selected` 从 row0 转移到 row1。
- 验证：Web a11y **155 unit + 9 binding golden**，clippy `-D warnings`、
  wasm32 a11y check、完整真实 Chrome smoke **PASS**；证据
  [`web-smoke-2026-12-07-aria-reconcile.log`](evidence/cross-platform/web-smoke-2026-12-07-aria-reconcile.log)。

### 2026-12-06 Web ARIA 文本镜像可编辑语义（工作树）

- `y901-a11y::aria` 的 `aria_attrs()` 为 `textbox` 输出
  `aria-readonly="false"`；禁用控件输出 `true`。多行控件从
  `props["multiline"]` 或 `state.multiline` 识别后输出
  `aria-multiline="true"`。非 textbox 角色不写这两类属性。
- 这只是**语义声明**：镜像仍是不可聚焦的 `div`，真实焦点、输入、composition
  与选区继续由隐藏原生 `<input>` / `<textarea>` 代理承担。没有引入
  `contenteditable`，也没有改变 B1/B2 的 `set_text_selection` 协议。
- 真实 Chrome `scripts/web-cdp-probe.mjs textarea` 同时读取
  `#y901-a11y-note-in` 与 `#y901-ime-multiline` 的 `getPartialAXTree`：
  镜像为 `role=textbox`、`name=备注`、`multiline=true`、`readonly=false`、
  `focused=false`、`ignored=false`；原生代理仍为 `focused=true`。
  初始与全选替换后都断言。
- **实测边界**：Chrome 会把 `div role=textbox` 的 AX value 换行折叠为空格；
  原生 `<textarea>` 保留 `\n`。因此完整多行正文的权威出口仍是原生代理，镜像
  只保证归一化文本一致。探针已按此规则断言，不把“镜像 value 等于含换行全文”
  当成通过条件。
- `y901-a11y` 单测新增 4 条（多行、state fallback、禁用 readonly、非 textbox
  不输出），`cargo test -p y901-a11y --offline` 通过；clippy `-D warnings`
  通过。完整真实 Chrome smoke 末行 `WEB SMOKE: PASS`。
- 证据
  [`web-smoke-2026-12-06-mirror-editable-semantics.log`](evidence/cross-platform/web-smoke-2026-12-06-mirror-editable-semantics.log)。
  设计边界见
  [`design/web-editable-a11y-mirror.md`](design/web-editable-a11y-mirror.md)。

### 2026-12-07 Web NVDA 镜像双断言与默认焦点读回（工作树）

- `scripts/web-cdp-probe.mjs` 新增 `nvda-editable-textarea` 与只读
  `nvda-editable-read`。前者在 `textarea-editable.html` 聚焦“备注”，
  `Ctrl+End` 后键入 `nvda` 与中文标记 `镜`，返回 widget、镜像 DOM、AX value
  和隐藏代理焦点状态；后者只读回当前持久化正文。
- `scripts/nvda-web-smoke.ps1 -Mirror` 自动选择
  `www/pkg-a11y-editable`、`textarea-editable.html` 与独立 profile。CDP 键入后
  通过 Chrome UIA 查找 `ControlType.Edit` / 名字“备注”，调用真实
  `SetFocus()`；PowerShell 同时断言正文变化、镜像 DOM、AX value、UIA
  `focused=true`、只读 CDP 回读与 `speech.speak` 中的“镜”。
- 实测 CDP、镜像 DOM、AX value 与只读回读均为
  `第一行\n第二行nvda镜`；UIA 返回
  `found=true / focused=true / error=''`；NVDA 实际播报
  “备注 / 编辑框 / 多行 … / 镜”，末行
  **`NVDA_WEB_MIRROR_SMOKE_OK`**。
- 默认路径同时加固：CDP `textarea` 探针后用 UIA
  `BoundingRectangle` 对“备注”执行一次真实鼠标点击，把 OS 焦点从 Chrome
  工具栏送进网页内容；再用真实 `NVDA+Tab` 读回
  “备注 / 编辑框 / 多行 / 当前值：替换 完成”（尾段 `替换\n`），末行
  **`NVDA_WEB_SMOKE_OK`**。
- **边界**：CDP 合成键入本身未稳定产生逐字 speech；镜像播报证据是键入后
  UIA 真实焦点读回。仍不是 OS 输入法候选窗、人耳主观听感、Safari/macOS
  或真人读屏器走查；实验 feature 仍默认关闭。
- 证据
  [`a11y-nvda-web-mirror-2026-12-07.log`](evidence/cross-platform/a11y-nvda-web-mirror-2026-12-07.log)、
  [`a11y-nvda-web-2026-12-07.log`](evidence/cross-platform/a11y-nvda-web-2026-12-07.log)。

### 2026-12-06 Web 真实 NVDA 机器语音验收（工作树）

- 新增 `scripts/nvda-web-smoke.ps1`：启动真实非 headless Chrome 与真实
  NVDA 2026.2，等待 `NVDA initialized`，用 `AttachThreadInput` + Alt +
  `SetForegroundWindow` 把 Chrome 带到前台，再运行现有 CDP `textarea` 探针。
- 脚本读取真实 NVDA `speech.speak` 日志并断言三段播报：
  “备注 / 编辑框 / 多行 / 当前值：第一行 第二行你 / 第二行你”、
  “切换目标 / 编辑框 / 当前值：tail / tail”、
  “备注 / 编辑框 / 多行 / 当前值：替换 完成 / 完成 已选择”。
  末行 **`NVDA_WEB_SMOKE_OK`**。
- 同一轮 CDP 结果保留 `initialAx` / `replacedAx`：多行代理为
  `role=textbox`、`name=备注`、完整 value、`multiline=true`、`focused=true`、
  `ignored=false`；`#y901-ime` ↔ `#y901-ime-multiline` 往返后焦点与正文保持。
- **边界**：这是真实 NVDA 机器语音事件，不是人耳对重音、停顿、自然度的主观
  验收；不是 Safari/macOS、也不是真实 OS 输入法候选窗验收。B2 仍是隐藏原生
  IME 代理，不是可编辑 ARIA 镜像；ARIA 镜像仍为只读结构。Web 保持 Tier 3。
- 证据
  [`a11y-nvda-web-2026-12-06.log`](evidence/cross-platform/a11y-nvda-web-2026-12-06.log)、
  [`a11y-nvda-web-run-2026-12-06.log`](evidence/cross-platform/a11y-nvda-web-run-2026-12-06.log)。

### 2026-12-06 Web IME B1 单行全文/选区代理（工作树）

- `y901-backend-web` 对单行、非敏感且声明 `set_text` 的 `TextInput` 维护
  `PendingImeEdit { text, anchor, cursor }`：非组字 DOM `input` 与 `compositionend`
  读取同一份全文/UTF-16 选区快照，下一帧用 `set_text_selection` 原子写回控件；
  帧末回写完整 value/selection，组字期间暂停回写以保留候选串；
- 空正文、删除、替换选区、反向选区和 grapheme cluster 吸附均由纯函数测试覆盖；
  Chrome 折叠选区会返回 `forward`，框架只在端点不同时比较方向；
- 真实 Chrome：AltGr `admin → admin@`；IME `admin → admin你 → admin你你`，
  代理选区 5/5 → 6/6 → 7/7；B1 阶段 `TextArea` 尚拒绝进入全文代理（已由上方
  B2 完成）；敏感字段和非文本焦点仍拒绝进入全文代理；
- 定向测试 Web **102** + binding **9**、UI **189**、Widgets **271** 无失败；
  Web clippy `-D warnings` 通过；完整 Web smoke `PASS`。证据
  [`ime-b1-focused-2026-12-06.log`](evidence/ime-b1-focused-2026-12-06.log)、
  [`web-smoke-2026-12-06-ime-b1.log`](evidence/cross-platform/web-smoke-2026-12-06-ime-b1.log)。
  <!-- counts-exempt -->
- 静态一致性：`check-doc-links.ps1`、`sync-doc-numbers.ps1 -Check`、
  `check-test-inventory.ps1` 均 `EXIT=0`；B1 阶段 inventory **230 binaries / 2245 tests**
  （B2 后为 **2246**）。
  浏览器探针新增 `initialCursorUtf16` / `initialAnchorUtf16`，初始隐藏代理选区
  改按 DOM UTF-16 断言。证据
  [`test-inventory-check-2026-12-06-ime-b1.log`](evidence/test-inventory-check-2026-12-06-ime-b1.log)。<!-- counts-exempt -->
- **B1 不是可编辑 ARIA 镜像**；多行 B2 已由上方续项完成，真人读屏器验收仍未完成。

### 2026-12-06 0.12 M4 文本热路径分配守卫（工作树）

- `crates/y901-ui/tests/text_alloc.rs` 新增默认门禁：线程局部计数分配器测
  默认 `draw_char` 的 1920 次混合 ASCII/CJK/emoji 绘制，release **0 分配**；
  同一二进制比较 2k→8k 字符折行，分配 **68→226 次 / 38,661→155,099 B**，
  测量调用 **2,155→8,617 次**，断言线性上界；<!-- counts-exempt -->
- `crates/y901-extras/tests/terminal_render_alloc.rs` 从源码字符串检查升级为
  真实计数：真实 `TerminalWidget` 80×24 整帧 `draws=661` / `fills=1` /
  **0 分配**，并保留 `terminal_render_has_no_to_string` 结构防线；
- 两个测试都是默认运行，不进入计时基准进程；`cargo test --workspace` / gate
  会直接抓住“每格偷偷分配”或折行分配超线性回归。证据
  [`text-alloc-2026-12-06.log`](evidence/text-alloc-2026-12-06.log)、
  [`terminal-render-alloc-2026-12-06.log`](evidence/terminal-render-alloc-2026-12-06.log)。
- Windows 当轮 **2150 passed / 0 failed / 97 ignored / 266 targets**，
  `--include-ignored` **2247 passed**，inventory **230 binaries / 2246 tests**；
  fmt、相关 crate clippy、架构/文档链接、文档数字变异自测与 CI 静态守卫均 PASS。<!-- counts-exempt -->

### 2026-12-06 原生/Web 调试字段与图集压力阈值统一（工作树）

- `Y901_PROFILE` 现在每 2 秒除人类文本外还输出
  `Y901_PROFILE_JSON=`：`schema_version=1`、`samples` / `window_frames`、
  `p50_us` / `p95_us` / `p99_us` / `max_us` 与 `max_frame`。
  `max_frame.total_frame` 与 `RenderStats.stages.total_frame` 同名；
  `present_stage` 报告真实上屏等价阶段（Win32 `present_blocking`、Web
  `canvas_blit`、X11 回退 `upload`），不可用时 `null` + 原因，不写 0。
- `desktop-debug` 的 `DebugProbe::set_frame_stats_enabled(true)` / `native_debug
  --stats` 静默维护同一 `FrameProfile`，快照字段 `debug.profile`；关闭统计立刻
  清空。Web `y901_debug_set_enabled_for(id, true)` 也把同 schema 放进
  `debug.profile`，关闭即 `null`；两端都不再各自造一套字段名。
- 新增 `y901_render::atlas_pressure::LIMITS` 作为图集压力阈值唯一来源。
  `ATLAS_PRESSURE_JSON` 升级到 schema v2 snake_case，并输出与实测字段同名的
  `limits`；原生 `native_debug` 顶层 / Web `renderer` 都带
  `atlasPressureSchemaVersion=2` 与 `atlasPressureLimits`。阈值只描述
  128×128 回归夹具，不是运行时自适应上限（0.13 M1 已升到 v3，见上方收口行）。
- 验证：`profile` 定向 **3/3**、图集阈值单测 **1/1**、Web debug **2/2**、
  `desktop_debug_probe` **13/13**；release `atlas_pressure` **1/1**（112 帧、
  热集重光栅化 0、单帧驱逐峰值 16、单帧脏区峰值 5、整图重打包 37）；真实
  Win32 软后端 `native-debug-smoke.ps1 -Soft` 末行
  `NATIVE DEBUG SMOKE: PASS`；`Y901_PROFILE=1` 实跑输出合法
  `Y901_PROFILE_JSON`。证据
  [`atlas-pressure-2026-12-06-schema2.log`](evidence/performance/atlas-pressure-2026-12-06-schema2.log)、
  [`native-debug-smoke-2026-12-06-profile.log`](evidence/native-debug-smoke-2026-12-06-profile.log)、
  [`native-debug-profile-stats-2026-12-06.json`](evidence/native-debug-profile-stats-2026-12-06.json)、
  [`profile-json-2026-12-06.log`](evidence/profile-json-2026-12-06.log)。<!-- counts-exempt -->

### 2026-12-06 X11 IBus InputContext 显式销毁闭环（工作树）

- `IbusIme` 的 Shutdown 现在带可选确认通道；连接线程在同一 D-Bus 连接上调用
  `org.freedesktop.IBus.Service.Destroy` 后再退出，随后 Drop join 并关闭连接。
  显式销毁失败不阻断关闭，连接回收仍兜底；普通路径不多等一次主线程回复；
- 真实 IBus 1.5.26 + libpinyin + Xvfb 验证两个独立弹层 context 的对象路径、
  FocusIn/FocusOut 与显式销毁；X11 crate lib **156/156**、真实 X11 弹层 IME
  **8/8**、完整 `real_window` **72 passed / 2 ignored**、`clippy -D warnings`
  均 PASS；证据
  `docs/evidence/linux-ibus-destroy-2026-12-06.log`、
  `docs/evidence/cross-platform/linux-x11-real-window-ibus-destroy-2026-12-06.log`；<!-- counts-exempt -->
- Linux 构建目录使用 `F:\Y901\target-linux`，工作树未 commit / tag / push。

### 2026-12-06 最终 Web / 模板 / 原生验收与磁盘收口（工作树）

- **Web release bundle**：`scripts/web-build.ps1 -Profile release` PASS；
  `www/pkg/y901_shell_bg.wasm` **1,118,503 B** / 预算 **1,310,720 B**；
  wasm-bindgen **0.2.129** 与 workspace lock 一致；
- **Web smoke**：真实 Chrome 完整复跑 **PASS**，32 个阶段（6 构建/绑定 +
  26 浏览器阶段），末行 `WEB SMOKE: PASS`；覆盖 ARIA 拓扑/内容恢复、同 id
  IME 抢占拒绝、同实例重试、真实触摸 pointer、文件拖放隐私、Web Tick、
  Fullscreen、WebGL2 场景/上下文恢复与多纹理批次、非安全上下文及 CDP
  权限拒绝剪贴板降级、开发者调试快照与严格 action 参数、多实例隔离；
- **模板 / 原生 smoke**：模板生命周期 smoke
  `[template-smoke] PASS`（`runtimesAfter=0 imeGone=True canvasStayed=True`）；
  Windows 原生 debug smoke 末行 `NATIVE DEBUG SMOKE: PASS`，覆盖 stats
  开关、语义树查询、脱敏查询、真实 secret 查询与弹层查询；
- **磁盘收口**：构建与临时目录只写 `F:\Y901\target*`。历史 `C:\Y901-target`
  与 `D:\Y901-target` 已迁移到 `H:\backup\Y901-target-C` /
  `H:\backup\Y901-target-D`，原目录不存在；源码与仓库证据未移动；
- **静态门禁**：post-doc 序列 8 项全部 PASS，含 14 条数字变异自测；证据
  `docs/evidence/static-gates-2026-12-06-post-doc-sync.log`；
- **状态（该轮历史快照，后续文本分配守卫轮次已增测）**：Windows 默认
  **2146 / 97 / 265**，include-ignored **2243**，inventory **229 / 2234**；<!-- counts-exempt -->
  工作树仍脏，未 commit、tag、push 或发布。

### 2026-12-06 Web 生命周期 P1、严格调试参数与 Web 门禁（工作树）

- **Web 生命周期 P1**：wasm `create_runtime()` 创建后立即登记
  `default` / `y901-canvas` runtime registry，修复临时 `Box` 析构后 rAF
  弱引用升级失败、页面停在首帧。帧内/重入 `dispose` 先打标，能在当前栈清理
  就同步清理，否则 `queueMicrotask` 在当前调用栈结束后重试；`dispose` 后不再
  排帧，移除 IME 桥与 ARIA 容器，canvas 保留；已销毁实例拒绝 `install`；
- **多实例探针**：无参 `y901_tree_probe` / `y901_debug_snapshot` 优先
  `default`，仅单实例时回退；多个 runtime 且无 `default` 时明确报错并提示
  `_for(instance_id)`，不再静默切实例；
- **严格调试 action**：`ActionSpec::validated_args` 在派发前按 schema 校验；
  无参动作只接受 `null` / 空对象，带参动作必须恰好一个声明参数；额外字段、
  缺参、错类型整次拒绝且无命令副作用；`Semantics::label` 固定为静态字段名，
  禁止拼接用户输入，敏感动态值由业务层脱敏后放 `value` / `description`；
- **隐私 / trace**：`MinimalHost::command` 只打印命令名与目标元数据，不打印
  参数；UI action trace 不再记录 `UiEvent::Tick`，避免 16ms 心跳约 2 秒冲掉
  真实 action；`debug.html` 自动刷新改为默认关闭；
- **门禁 / 证据**：`gate.ps1 -WebSmoke` 严格要求 `WEB SMOKE: PASS` 并追加
  `web-template-smoke.ps1` 的 `[template-smoke] PASS`；该轮真实 Chrome 25 个检查点、
  debug-trace 专项（2 条 action、额外字段被拒、零 sentinel 泄漏）与模板生命周期
  smoke 均 PASS。默认测试 **2082 passed / 0 failed / 90 ignored / 261 targets**，
  inventory **226 binaries / 2163 tests**；fmt、原生/wasm lib clippy、rustdoc
  `-D warnings` 通过；
- **wasm 门禁**：`cargo check --workspace --target wasm32-unknown-unknown
  --all-targets` 已纳入门禁；平台 crate 已 target-gate，`empty_state` 等
  桌面 example 已补 wasm 分支（`web_time::Instant`）。完整 Windows gate
  已在 P1 后重跑并通过（`GATE OK (CACHED DB 1.2d; offline audit)`），Linux
  证据仍需在干净树重跑。工作树仍脏，未 commit / tag / push。

### 2026-12-05 0.12 M1 Text 2.0（工作树）

- `shaping` feature 从 `y901` / `y901-shell` 门面转发；`TextMetrics` 新增
  `caret_x` / `caret_offset` 默认契约；`ShapedLayout` 增加逻辑偏移到视觉 X 的
  shaped 光标表，`SoftBackend` / `GpuCanvas` 已覆盖；
- `TextInput` 的排版、选区与点击命中改为 grapheme cluster + shaped 光标表，
  RTL 纯文本的逻辑起点/末尾与视觉左右边缘一致；默认 cell 行为不变；
- `TextMetrics` 新增可选 `shaped_line`，`TextArea` 的 shaped 软换行、点击命中、
  上下移动、IME 候选点、光标与选区全部消费同一份宽度/光标表；折行以 grapheme
  cluster 为最小单位，RTL 选区按视觉 `min/max` 归一化；
- 新增 `text_i18n` 示例、Arabic/Hebrew/Devanagari/bidi 光标测试，以及真实
  `SoftBackend` 下的 RTL `TextInput` / `TextArea` 点击端到端测试，以及 shaped
  折行、跨行命中与选区归一化单测；
- 修复上一轮留下的 `TextInput` 大文本排版 O(n²)：`layout_from_metrics`
  优先用 `shaped_line`，非 shaping 后端按 cluster 增量量宽；20 万字符
  perf guard 从数分钟恢复 **0.03s**，并新增 512 字符计数回归；
- 定向验证：`TextArea` **49 passed / 1 ignored**、真实 `SoftBackend`
  `TextArea` **1 passed**、`TextInput` **25 passed**、`perf_guards`
  **2 passed / 0.03s**、`shaped_caret` **5 passed**；相关 clippy
  `-D warnings` 通过；
- Windows D3D11 已接入 shaping：`shaping` feature 下默认自研
  `MyFontEngine`，`Y901_FONT=legacy` 显式回退 DirectWrite；`draw_text` /
  `measure_text` / `shaped_line` / `caret_x` / `caret_offset` 共用同一份
  shaped 布局缓存；启动时注册平台回退链（并补上真实存在的 `Nirmala.ttc`），
  真窗口 `shaped_d3d` 像素验收通过；
- `RichText` 段落改为按真实宽度折行：优先 shaped 宽度、Unicode 字形簇断点、
  显式换行与空格优先、span 边界保留；`measure` / `measure_last` / `render`
  共用一份折行缓存；新增 10 条折行测试与长文本线性量宽守卫；
- shaped Label 真实 `SoftBackend` 验收通过：Arabic/Hebrew/mixed bidi 窄宽
  折行行数等于测量高度/行高、逐行不超宽、非空白字符不丢；
- Linux/X11 真窗口 shaped 证据：`X11Window::render_tree` →
  `SoftBackend` 像素回读，Arabic/Hebrew 墨迹宽度与独立 `shape_text` 偏差
  ≤ 2px（[linux-x11-shaped-2026-12-05.log](evidence/cross-platform/linux-x11-shaped-2026-12-05.log)）；
- Web 新增 `y901_font_fallback_loaded(_for)`：主/回退字体按实例缓存、主字体
  重载时重放回退链，支持“回退先到”；`www/shaped.html` +
  `scripts/web-shaping-smoke.ps1` 在真实 Chrome 中验证 3/3 回退字体、
  runtime 帧/上屏计数与 canvas 墨迹变化
  （[web-shaping-m1-2026-12-05.log](evidence/web-shaping-m1-2026-12-05.log)）。
  三平台真实渲染证据已补齐；M1 收尾中的 emoji cluster、缺字诊断、CJK 避头尾、
  Win32 shaping 状态与 Web 坏回退回归见下一节；剩余矩阵与 Web 大字体观测仍在补。
  0.11.0 的提交 / tag / crates.io 三项人工发布阻塞不变；

### 2026-12-05 0.12 M1 P0/P1 收尾（工作树）

- **emoji / grapheme cluster**：`y901-ui::cluster` 成为唯一边界实现，render
  层不再维护第二套“同脚本合并”逻辑；ZWJ 后只联合 emoji/RI，补齐肤色修饰符、
  区域指示符成对、emoji tag、keycap、家庭 ZWJ。`TextBuffer` /
  `TextInput` / `TextArea` 的 Backspace / Delete / caret 只落整簇边界；
- **缺字可观测化**：`FontEngine` 新增 `GlyphCoverage::{Present, Substituted,
  Missing}`、`coverage_report` 与 `missing_chars`；`SoftBackend` 在 cell /
  sized / shaped 三路径记录缺字与替身字形，按字符去重计数并只打一次日志，
  `set_font` / `push_fallback` 会正确失效缓存。shaped 路径保留字体
  `.notdef`，cell 路径跳过但留下可查询的 Unicode 码点；
- **CJK 避头尾 v1**：`y901-ui::wrap` 统一提供 `FORBIDDEN_LINE_START` /
  `FORBIDDEN_LINE_END` 与 `adjust_kinsoku_boundary`；Label、RichText 与
  TextArea shaped 软换行共用同一入口，折行同时保证 grapheme cluster 完整；
- **Win32 shaping 状态**：`ShapingEngineStatus::{SelfEngine, LegacyExplicit,
  LegacyAutoFallback}`，启动期自动回退可查询，运行期 `set_font` 自动降级返回
  `Err` 且保留旧引擎；`Window::shaping_active()` /
  `shaping_engine_name()` 暴露状态。`shaped_d3d` 真窗口断言默认
  `engine=self`、显式 `Y901_FONT=legacy` 为 `engine=legacy`；
- **Web 字体状态机**：主字体到达前缓存回退字体先校验，重复回退与同字节主字体
  去重，空/坏回退不再污染后续合法主字体；`www/shaped.html` 新增
  `?font_error_regression=1`，真实 Chrome 验证坏回退被拒绝且主字体仍成功；
- **验证**：Windows 默认轮 **1947 passed / 0 failed / 77 ignored / 250
  targets**，`--include-ignored` **2024 passed / 0 failed**，inventory
  **219 binaries / 2015 tests**；定向 `y901-ui`、`y901-widgets`、
  `y901-render` shaping、Win32 shaping 与 Web smoke 均通过。Linux 全量复验
  结果以本轮最终日志写回为准。

### 2026-12-05 0.12 质量收口、Web live region 与 Win32 生命周期加固（工作树）

- FormField 的密码语义现在由外层 group 继承：`sensitive=true` 时 group 的
  `snapshot_json()` / AccessKit / ARIA 描述都固定输出脱敏占位，group props
  不再携带错误原文；新增敏感 group 集成回归，`form_field` 共 **15 passed**；
- Web 永久校验公告 live region 使用稳定标记
  `data-y901-live-region="true"` 和独立命名空间 id（默认 `y901-live`，
  多实例 `y901-live-{instance_id}`）。`web-cdp-probe.mjs` 不再猜 `[role="alert"]`，
  而是按标记定位并按 backend DOM node id 精确核对 AXTree；`a11y-form`
  步骤同时验证 required / invalid、焦点代理、group 脱敏与
  `sensitiveError` 不进入 DOM / IME / AX 文本；
- Win32 生命周期改为 HWND + `WindowLifecycle` 身份校验：`PENDING_NCCREATE`
  只清理本次创建的表项，`WM_NCDESTROY` 不再投递会污染后续窗口的
  `WM_QUIT`；新增 `try_close()`，重复关闭幂等，旧对象在 HWND 被复用后执行
  `close` / `Drop` / `set_fullscreen` 也不会触碰新窗口；
  `wm_session` **14 passed**、`wm_close` **6 passed**、
  `window_session_contract` **7 passed**；
- D3D11 设备丢失重试按 attempt 回滚 `gpu_execute` / `gpu_failed` 快照：
  被淘汰尝试的 timestamp 不再累计或污染重试帧，CPU 提交、Present 与
  上传计数器仍按既有重试契约累计；
- Windows 默认全量 **1900 passed / 0 failed / 77 ignored / 243 targets**；
  `--include-ignored` **1977 passed / 0 failed / 243 targets**，
  `INCLUDE_IGNORED=0 SKIPS=0`；inventory **218 binaries / 1968 tests**；
- 真实 Chrome 全量 smoke 新增 `a11y-form` required / invalid / live region /
  敏感 group 断言；最终结果以
  [web-smoke-2026-12-05-a11y-wm-final.log](evidence/cross-platform/web-smoke-2026-12-05-a11y-wm-final.log)
  为准；
- Linux 本轮未重跑，保留 2026-12-05 全量证据
  **1837 passed / 40 ignored / 243 targets**；
- 仍保留的已知边界：D3D11 `compositor` 没有 DWM 完成回执；X11 混合 DPI /
  多显示器边缘夹取与真实 IBus/Orca 人工交互仍需补测；自定义拖拽控件必须
  覆写 `Widget::pointer_capture_lost()`。

### 2026-12-05 六路并行 P0/P1、ID 唯一性收口与最终验收（工作树）

- UI / Widgets：浮层命中改为最深层控件并完整走 `Capture → Target → Bubble`；
  模态顶层隔离位置事件，dismiss guard 阻断关闭浮层后的配对 MouseUp；pointer
  capture 按主树/浮层 owner-scoped 保存，`close_popup` / `close_all_popups`
  原子清理并调用 `Widget::pointer_capture_lost()`。Form 同 id 合法目标统一走
  `set_focus`，veto 时立即停止；Slider / TextInput / TextArea / ScrollView /
  Scrollbar / ListView / SplitView / Table 均接入捕获丢失钩子；
- 焦点 / 语义：`Focus(true)` veto 回滚旧焦点，回滚再被 veto 时清空树焦点；
  隐藏浮层不再接收键盘/Action 或生成原生弹层表面；`Semantics` 使用手写脱敏
  `Debug`，`snapshot_json()` 对 `sensitive=true` 节点的
  `value` / `description` 输出 `<redacted>`，`state` / `props` 清空为 `{}`；
- Runtime / Render / Web：旧 Win32 事件源 `WM_QUIT` 保留 forced-close 并 drain
  同轮事件；Soft/GPU 共用 shaped 布局缓存且 `set_font` 后失效；
  `A11yActionWithArgs` 与 `take_actions_with_args()` 保留旧结构体字面量兼容；
  Web smoke 对 GPU vendor/renderer 做硬件断言，软件 WebGL 需显式 opt-in；
- GPU：`hw-smoke.ps1 -NoRecord` **77 passed / 0 failed / 0 SKIP**，约 354s；
  本机 RTX 4060 Laptop / 驱动 581.57 / 8188 MiB。GPU 只直接加速真实
  D3D11/WebGL 绘制与 Present；rustc/cargo、布局、shaping、CPU 字形光栅不会
  自动变成 GPU 加速；当前主要帧耗时仍是 Present/DWM；
- Windows 最终：**1878 passed / 0 failed / 77 ignored / 243 targets**，
  `--include-ignored` **1955 passed / 0 failed**、`SKIPS=0`，inventory
  **218 binaries / 1946 tests**；
- Linux 最终：**1837 passed / 40 ignored / 243 targets**，11 步
  `EXIT_0` / `LINUX VERIFY: OK`；`real_window` **40+2 ignored**，golden
  **37**，AT-SPI **73+1 doctest**，X11 GPU **4/4**，protocol-resize **10/10**；
  证据 [linux-verify-v0.11.0-fix-review-2026-12-05.log](evidence/cross-platform/linux-verify-v0.11.0-fix-review-2026-12-05.log)；
  另定向复验 runtime `render_stats` **26 passed**、`render_stats_lifecycle`
  **9 passed**、X11 `render_stats_x11` **2 passed**（强制软路径），证据
  [linux-render-stats-gpu-timestamp-2026-12-05.log](evidence/cross-platform/linux-render-stats-gpu-timestamp-2026-12-05.log)；
- Web 最终：后端默认 **94 passed**，`a11y` feature **130 passed**，
  `y901-a11y` **71 passed + 1 doctest**；真实 Chrome smoke **21 步 PASS**，
  WebGL2 实测 `NVIDIA RTX 4060 Laptop / ANGLE Direct3D11`（不是 SwiftShader）；
  证据 [web-smoke-v0.11.0-fix-review-2026-12-05.log](evidence/cross-platform/web-smoke-v0.11.0-fix-review-2026-12-05.log)；
- 完整 `-Online` 门禁 **GATE OK（在线 audit）**：
  fmt / 测试计数 / inventory / clippy / 像素哈希 / wasm **499,390 B** / rustdoc /
  架构边界 / 文档数字全部通过；advisory DB 在线刷新成功，0 漏洞，7 条允许
  warning（6 条 unmaintained + `pin-project-lite` yanked）；证据
  [gate-v0.11.0-final-2026-12-05.log](evidence/gate-v0.11.0-final-2026-12-05.log)；
- 发布前最终复检 **GATE OK**（1878 passed / 77 ignored / 243 targets；
  clippy 0 warning；像素哈希与 wasm 体积不变）
  [gate-v0.11.0-final-2026-12-05.log](evidence/gate-v0.11.0-final-2026-12-05.log)；
  发布就绪自动项全 PASS（fmt / 版本 / semver 纪律 / 打包 12/12 /
  `cargo deny` / `cargo semver-checks` v0.10.0 / 凭据 / 无障碍 / Linux 证据），
  仅剩工作树提交、annotated `v0.11.0` tag 与 crates.io/GitHub Release 三项
  人工/授权阻塞项 [release-readiness-v0.11.0-final-2026-12-05.log](evidence/release-readiness-v0.11.0-final-2026-12-05.log)；
- ID 全局唯一性：`UiTree::duplicate_ids()` 同时扫描主树与全部浮层；
  `add_node` / `insert_node` / `open_popup` / `open_modal_popup` 拒绝任何跨层
  或子树内部重复 ID，关闭浮层后其 ID 可复用；新增 8 条 `id_conflicts` 回归；
- Web action 调试脱敏：`A11yActionWithArgs` 的 `Debug` 将 `args` 固定显示为
  `<redacted>`，`target` / `name` 保持可读；公开字段、构造器与派发行为不变，
  新增 1 条回归；
- Windows 会话生命周期：`Options::on_session_end_query` 在
  `WM_QUERYENDSESSION` 同步执行应用守卫，可真正否决普通注销/关机；关键关机
  强制放行但仍通知应用。`WM_ENDSESSION` 产生 `RawEvent::SessionEnd`，运行时
  调用 `Host::on_session_end` 后走不可否决的确定性收尾；`wParam == 0` 会撤回
  尚未消费的最终事件。`wait_events` 遇到 `WM_QUIT` 时也会先 drain 同轮事件；
- D3D11 GPU 计时：统计开启时用 timestamp/disjoint query 实测 draw+blit，
  帧末在 CPU submit 收口后轮询 `GetData`（2s 上限）；查询失败写
  `frame_unavailable` 而不是 0，`compositor` 仍不可测。真机 420×240 帧
  实测 `gpu_execute = 55.296 µs`（[证据](evidence/render-stats-gpu-timestamp-2026-12-05.log)）；
  `backend_stage_sum()` 排除并发 GPU 区间；
- 仍保留的已知边界：自定义拖拽控件需覆写
  `pointer_capture_lost()`；旧 `take_actions()` 会丢弃兼容参数；X11 混合 DPI /
  多显示器边缘夹取与真实 IBus/Orca 人工交互未完全覆盖；D3D11 `gpu_execute`
  已用 timestamp/disjoint query 真机实测（统计开启时同步轮询，默认路径不执行
  查询），`compositor` 仍无完成回执。
### 2026-12-04 v0.10.0 正式发布（已完成）

- release commit `93b8f61`；annotated tag `v0.10.0`（tag object
  `165790dd`）已推送。12/12 crate 按依赖顺序上传成功，crates.io API 复核均为
  `max_version=0.10.0` / `yanked=false`。
- 仓库外 consumer 从 crates.io 解析 `y901 = "0.10.0"` 并编译通过；
  docs.rs `0.10.0` 页面 HTTP 200。
- GitHub Release [v0.10.0](https://github.com/901548/y901/releases/tag/v0.10.0)
  已创建，`isDraft=false` / `isPrerelease=false`。
- 发布前最终门禁保持 `GATE OK`：Windows 1727 passed / 0 failed / 77 ignored /
  231 targets，clippy 0 warning，像素哈希 `0xF7455CCE7781A864` 未变，
  wasm **499,390 B**；Linux 11/11 步 `EXIT_0`；Web Chrome smoke 21/21 PASS。
- 证据：[publish-v0.10.0-2026-12-04.log](evidence/publish-v0.10.0-2026-12-04.log)、
  [crates-io-v0.10.0-2026-12-04.log](evidence/crates-io-v0.10.0-2026-12-04.log)、
  [github-release-v0.10.0-2026-12-04.log](evidence/github-release-v0.10.0-2026-12-04.log)、
  [downstream-consumer-v0.10.0-2026-12-04.log](evidence/downstream-consumer-v0.10.0-2026-12-04.log)、
  [docsrs-v0.10.0-2026-12-04.log](evidence/docsrs-v0.10.0-2026-12-04.log)。

### 2026-12-04 项目分块设计与依赖守卫（工作树，0.11.0）

- 新增 [ARCHITECTURE_BLOCKS.md](ARCHITECTURE_BLOCKS.md)：定义 B0–B9 十个逻辑块、
  依赖白名单、UI/组件/渲染/运行期内部子块、接口所有权与新代码归属规则；
- 新增 `scripts/check-architecture.ps1` 并接入 `scripts/gate.ps1`，用
  `cargo metadata` 检查内部生产依赖；`dev-dependencies` 不参与生产边界判断；
- 物理 crate 暂不搬迁，优先固定逻辑边界，避免破坏现有公开路径与发布结构。

### 2026-12-04 Form 聚合校验控制器（工作树，0.11.0）

- 新增 `y901_widgets::Form` / `FormReport` / `FormFieldError` / `FormValidation`：
  应用读取值后统一运行 `required` / `ensure` / `min_chars` / `max_chars` /
  `error`；字段按注册顺序汇总，同字段保留首错，未注册错误追加；
- `validate_and_apply` 将错误文案与无效态写回 `FormField`，错误显隐变化时请求
  重排，并聚焦首个可聚焦的无效字段；缺失字段、非 `FormField` 节点、不可聚焦
  目标均安全跳过，校验通过时不抢当前焦点；`apply` 重复调用幂等；
- `FormReport` 提供首错、消息迭代、`summary` / `summary_with` 与稳定 JSON；
  `FormField` 新增 `is_required` / `is_invalid` / `error_text` / `focus_target`；
- 集成测试覆盖 `add_field` 重复/空 id 拒绝、未注册但存在的字段写回、`clear`
  延迟到下一次 `apply` 才改控件，以及校验失败时 `validate_and_apply` 返回
  `false`；
- `Form` 已进入 `y901_widgets::prelude` 与 `y901::prelude`；示例
  `cargo run -p y901-shell --example form_field` 已切换到聚合校验；
- 新增 10 条 Form 集成测试、1 条 FormField 访问器测试与 2 条 Form doctest；
  Windows **1740 passed / 0 failed / 77 ignored / 232 targets**，<!-- counts-exempt -->
  `--include-ignored` **1817 passed**，inventory **209 binaries / 1808 tests**；<!-- counts-exempt -->
- Linux 定向验证 `form` / `form_field` **19 passed** 且
  `cargo clippy -p y901-widgets --all-targets -D warnings` 为 0，
  证据 [linux-form-validation-2026-12-04.log](evidence/cross-platform/linux-form-validation-2026-12-04.log)；
- wasm32 编译 `y901-widgets` 与单入口 `y901` 均通过；门禁 wasm release 产物
  仍为 **499,390 B**，证据 [wasm-form-validation-2026-12-04.log](evidence/wasm-form-validation-2026-12-04.log)；
- Windows 完整门禁 `GATE OK`：clippy 0 warning、像素哈希
  `0xF7455CCE7781A864` 未变、rustdoc / 文档数字通过；在线审计 0 漏洞、
  7 条允许 warning。证据
  [gate-v0.11.0-form-validation-2026-12-04.log](evidence/gate-v0.11.0-form-validation-2026-12-04.log)。

### 2026-12-04 FormField 表单字段包装与穿透容器投影（工作树）

- 新增 `y901_widgets::FormField`：标签、帮助文字、错误文字、必填与无效态
  组合为一个通用包装控件；支持 DPI 缩放、窄宽度折行、动态错误显隐与运行时
  `set_label` / `set_help_text` / `set_error` / `clear_error` / `set_required` /
  `set_invalid`；
- 点击标签行聚焦第一个可聚焦后代（可穿过普通容器）；错误态使用错误色，
  必填星号与帮助/错误文字参与真实布局；
- `Semantics` 新增顶层 `required` / `invalid`，AccessKit 映射
  `set_required` / `set_invalid`，ARIA 输出 `aria-required` / `aria-invalid`；
  `hash_semantics`、订阅 patch 与 `snapshot_json()` 均已同步新字段；
- 新增 `Widget::decorate_child_semantics` 与 `decorate_descendant_semantics`：
  包装容器可把字段名、描述与校验状态投影到第一个可聚焦后代，可穿过 `Flex`
  等普通容器；子控件显式语义优先，`snapshot()` 与 `snapshot_json()` 共用
  同一份投影；
- `y901` 门面 prelude 已导出 `FormField`；新增可运行示例
  `cargo run -p y901-shell --example form_field`；
- 新增 8 条 FormField 集成测试（含两层 `Flex` 的 `snapshot()` / RPC 投影）、
  2 条无障碍 required/invalid 单测与 1 条 FormField doctest；新增 1 个测试目标；
- Windows 默认全量 **1727 passed / 0 failed / 77 ignored / 231 targets**，
  `--include-ignored` **1804 passed**；inventory **208 binaries / 1797 tests**。<!-- counts-exempt -->
  证据 [gate-v0.10.0-form-field-nested-2026-12-04.log](evidence/gate-v0.10.0-form-field-nested-2026-12-04.log)、
  [test-include-ignored-form-field-nested-2026-12-04.log](evidence/test-include-ignored-form-field-nested-2026-12-04.log)；
  inventory 见门禁的 test-inventory 步骤。
- Linux 完整 11 步验收全 `EXIT_0`：**1687 passed / 40 ignored / 231 targets**，<!-- counts-exempt -->
  `real_window` **25 + 2 ignored**，golden **37 passed**，AT-SPI **63 + 1 doctest**，
  workspace clippy 0 warning。证据
  [linux-verify-form-field-nested-2026-12-04.log](evidence/cross-platform/linux-verify-form-field-nested-2026-12-04.log)。
- Web 真实 Chrome smoke **21 步 PASS**：ARIA 镜像 / 节点激活、Web Tick、WebGL2
  场景、剪贴板降级与开发者调试接口均通过；证据
  [web-smoke-form-field-nested-2026-12-04.log](evidence/cross-platform/web-smoke-form-field-nested-2026-12-04.log)。
- Windows 完整门禁 `GATE OK`：fmt / test / inventory / clippy 0 warning /
  像素哈希 `0xF7455CCE7781A864` / wasm **499,390 B** / rustdoc / doc 数字全部通过；
  audit 在线刷新成功（`stale=False`），0 漏洞、7 条允许 warning。证据
  [gate-v0.10.0-form-field-nested-2026-12-04.log](evidence/gate-v0.10.0-form-field-nested-2026-12-04.log)。
- `0.10.0` 发布就绪自动项全部 PASS：packaging 12/12、`cargo deny`、
  `cargo semver-checks`（基线 `v0.9.0`）与 Linux 证据新鲜度均通过；仅剩
  工作区提交、`v0.10.0` tag 与 crates.io 上传三项授权阻塞。证据
  [release-readiness-v0.10.0-form-field-nested-2026-12-04.log](evidence/release-readiness-v0.10.0-form-field-nested-2026-12-04.log)。

### 2026-12-04 切换与选择控件统一变化事件（工作树）

- `Checkbox` / `Switch` 补齐 `.change_command(Command)`，`Switch` 新增
  `.on_change(fn(bool))`；鼠标、键盘与无障碍动作共用同一出口，命令参数为
  `bool`，长按不重复切换；
- `RadioGroup` / `Tabs` 补齐 `.change_command(Command)`，`Tabs` 新增
  `.on_change(fn(usize))`；鼠标、方向键、`Home` / `End` 与无障碍 `select`
  命令参数为 `{"index": usize}`，同值重选与越界动作静默；
- 构造器初始状态不通知；程序化 `select()` 只触发真实变化的回调，不产生输入
  命令；`Tabs::selection()` 保持只读观察约定，直接写 `Rc<Cell>` 会绕过通知；
- 新增 5 条单测，并扩展虚拟标签/单选项集成断言；
  `cargo test -p y901-widgets --lib` 为 **239 passed / 0 failed / 1 ignored**。<!-- counts-exempt -->
- Windows 全量 **1705 passed / 0 failed / 77 ignored / 229 targets**，
  `--include-ignored` **1782 passed**；inventory **206 binaries / 1776 tests**。<!-- counts-exempt -->
- Linux 完整 11 步验收全 `EXIT_0`：**1665 passed / 40 ignored / 229 targets**，
  `real_window` **25 + 2 ignored**，golden **37 passed**，AT-SPI **61 + 1 doctest**，
  workspace clippy 0 warning。证据
  [linux-verify-change-events-2026-12-04.log](evidence/cross-platform/linux-verify-change-events-2026-12-04.log)。<!-- counts-exempt -->
- Windows 完整门禁 `GATE OK`：fmt / test / inventory / clippy 0 warning /
  像素哈希 `0xF7455CCE7781A864` / wasm **499,390 B** / rustdoc / doc 数字全部通过；
  advisory 刷新失败后使用 0.6 天缓存库，0 漏洞、7 条允许 warning。证据
  [gate-v0.10.0-change-events-2026-12-04.log](evidence/gate-v0.10.0-change-events-2026-12-04.log)。
- Web 真实 Chrome smoke **21 步 PASS**：含 Tabs 键盘 / ARIA、ARIA 节点委托激活、
  焦点代理、Web Tick 与 WebGL2 场景恢复。证据
  [web-smoke-change-events-2026-12-04.log](evidence/cross-platform/web-smoke-change-events-2026-12-04.log)。
- `0.10.0` 发布就绪自动项全部 PASS：packaging 12/12、`cargo deny`、`cargo semver-checks`
  （基线 `v0.9.0`）与 Linux 证据新鲜度均通过；仅剩工作区提交、`v0.10.0` tag
  与 crates.io 上传三项授权阻塞。证据
  [release-readiness-v0.10.0-change-events-2026-12-04.log](evidence/release-readiness-v0.10.0-change-events-2026-12-04.log)。

### 2026-12-04 表单交互控件统一禁用态（工作树）

- `Checkbox` / `Switch` / `RadioGroup` / `Tabs` / `Slider` / `ComboBox`
  新增 `.disabled(bool)` 与 `Widget::is_disabled()`；
- 禁用节点退出 Tab / Shift+Tab；鼠标、滚轮、键盘、`KeyRepeat` 与无障碍
  `Action` 全部忽略，不触发回调或变化命令；
- 顶层语义保持可见并报告 `disabled=true`，`RadioGroup` / `Tabs` 的虚拟
  子项逐项报告禁用；渲染使用 `State::Disabled`；
- `Tabs` 仍处理 `Tick`，过渡动画不会被冻结；程序侧 `select()` /
  `set_value()` 仍可更新状态，便于应用回填或同步外部数据；
- 新增 11 条集成测试，覆盖语义、输入拒绝、Tab 跳过、虚拟子项、程序化更新、
  `Tabs` 动画与主题配色；`cargo test -p y901-widgets --test disabled_controls`
  为 **11 passed / 0 failed**。<!-- counts-exempt -->
- Windows 默认全量 **1716 passed / 0 failed / 77 ignored / 230 targets**，
  `--include-ignored` **1793 passed**；inventory **207 binaries / 1787 tests**。<!-- counts-exempt -->
  证据 [test-count-disabled-controls-2026-12-04.log](evidence/test-count-disabled-controls-2026-12-04.log)、
  [test-include-ignored-disabled-controls-2026-12-04.log](evidence/test-include-ignored-disabled-controls-2026-12-04.log)、
  [test-inventory-disabled-controls-2026-12-04.log](evidence/test-inventory-disabled-controls-2026-12-04.log)。
- Linux 完整 11 步验收全 `EXIT_0`：**1676 passed / 40 ignored / 230 targets**，<!-- counts-exempt -->
  `real_window` **25 + 2 ignored**，golden **37 passed**，AT-SPI **61 + 1 doctest**，
  workspace clippy 0 warning。证据
  [linux-verify-disabled-controls-2026-12-04.log](evidence/cross-platform/linux-verify-disabled-controls-2026-12-04.log)。
- Web 真实 Chrome smoke **21 步 PASS**：禁用态回归覆盖的 Tab / ARIA 路径、Web Tick、
  WebGL2 场景、剪贴板降级与开发者调试接口均通过。证据
  [web-smoke-disabled-controls-2026-12-04.log](evidence/cross-platform/web-smoke-disabled-controls-2026-12-04.log)。
- Windows 完整门禁 `GATE OK`：fmt / test / inventory / clippy 0 warning /
  像素哈希 `0xF7455CCE7781A864` / wasm **499,390 B** / rustdoc / doc 数字全部通过；
  advisory 刷新失败后使用 0.6 天缓存库，0 漏洞、7 条允许 warning。证据
  [gate-v0.10.0-disabled-controls-2026-12-04.log](evidence/gate-v0.10.0-disabled-controls-2026-12-04.log)。
- `0.10.0` 发布就绪自动项全部 PASS：packaging 12/12、`cargo deny`、
  `cargo semver-checks`（基线 `v0.9.0`）与 Linux 证据新鲜度均通过；仅剩
  工作区提交、`v0.10.0` tag 与 crates.io 上传三项授权阻塞。证据
  [release-readiness-v0.10.0-disabled-controls-2026-12-04.log](evidence/release-readiness-v0.10.0-disabled-controls-2026-12-04.log)。

### 2026-12-04 Slider 键盘与滚轮（工作树）

- `Slider` 默认步进从 `0.05` 调整为 `0.01`，新增 `.step(f32)`：只接受有限且
  大于 `0` 的值，非法值忽略，上限收敛为 `1.0`；
- 键盘支持 `←` / `↓` 减一步、`→` / `↑` 加一步，`Shift` 组合键按 ×10；
  `Home` / `End` 跳到两端，`PageDown` / `PageUp` 按 10% 移动；`Ctrl` / `Alt`
  组合键放行给应用；到达边界仍返回 `Handled`，避免焦点/事件漂移；
- 滚轮只在指针位于控件内且增量非零时处理，正值增加、负值减少；
  `Shift+滚轮` 与 `Shift+方向键` 一致；控件外、零增量与 `Ctrl` / `Alt`
  组合键放行，边界仍消费滚轮避免穿透页面；
- 语义树 `value_step` 直接使用 `.step()`，修复旧版“语义步进 0.01、键盘步进
  0.05”的不一致；`.on_change(fn(f32))` 只在值真正变化时触发，鼠标拖拽、
  键盘、滚轮、`set_value()` 与无障碍 `set_value` 动作共用同一出口；
- 新增 3 条单测；`cargo test -p y901-widgets --lib` 为
  **234 passed / 0 failed / 1 ignored**。<!-- counts-exempt -->
- Windows 全量 **1700 passed / 0 failed / 77 ignored / 229 targets**，
  `--include-ignored` **1777 passed**。
- inventory **206 binaries / 1771 tests**。<!-- counts-exempt -->
- Linux 完整 11 步验收全 `EXIT_0`：**1660 passed / 40 ignored / 229 targets**，
  `real_window` **25 + 2 ignored**，golden **37 passed**，AT-SPI **61 + 1 doctest**，
  workspace clippy 0 warning。证据
  [linux-verify-slider-input-2026-12-04.log](evidence/cross-platform/linux-verify-slider-input-2026-12-04.log)。
- Windows 完整门禁 `GATE OK`：fmt / inventory / clippy 0 warning / 像素哈希
  `0xF7455CCE7781A864` / wasm **499,390 B** / doc 数字 / audit 全部通过；证据
  [gate-v0.10.0-slider-input-2026-12-04.log](evidence/gate-v0.10.0-slider-input-2026-12-04.log)。
- `0.10.0` 发布就绪自动项全部 PASS：packaging 12/12、`cargo deny`、
  `cargo semver-checks`（基线 `v0.9.0`）均通过；仅剩工作区提交、`v0.10.0` tag
  与 crates.io 上传三项授权阻塞。证据
  [release-readiness-v0.10.0-slider-input-2026-12-04.log](evidence/release-readiness-v0.10.0-slider-input-2026-12-04.log)。

### 2026-12-04 NumberInput 滚轮 + ComboBox 选中事件（工作树）

- `NumberInput` 补齐路线图承诺的滚轮步进：指针在输入框内且控件启用时，每个
  滚轮事件按方向步进一次，`Shift+滚轮` ×10；不要求先聚焦，也不把
  `delta=120` 当作 120 步。边界仍消费事件，避免滚动穿透页面；控件外、
  禁用与零增量放行。
- 滚轮复用 `nudge()`：编辑态先采纳缓冲再步进，`.on_change(fn(f64))` /
  `.change_command(Command)` 只收到最终值一次。
- `ComboBox` 新增 `.on_change(fn(usize))` / `.change_command(Command)`：
  弹层回传、键盘 `↑` / `↓`、无障碍 `select` 与鼠标选择共用一个选中出口；
  回调和命令各恰好一次，参数为 `{"index": usize}`。构造器预选与同值重选
  不通知；`.command()` 保留为兼容别名。
- 新增 5 条单测；`cargo test -p y901-widgets --lib` 为
  **231 passed / 0 failed / 1 ignored**，Windows 全量
  **1697 passed / 0 failed / 77 ignored / 229 targets**，
  `--include-ignored` **1774 passed**，inventory **206 binaries / 1768 tests**。<!-- counts-exempt -->
- Linux 完整 11 步验收全 `EXIT_0`：**1657 passed / 40 ignored / 229 targets**，<!-- counts-exempt -->
  `real_window` **25 + 2 ignored**，golden **37 passed**，AT-SPI **61 + 1 doctest**，
  workspace clippy 0 warning。证据
  [linux-verify-number-input-wheel-combo-events-2026-12-04.log](evidence/cross-platform/linux-verify-number-input-wheel-combo-events-2026-12-04.log)。

### 2026-12-04 NumberInput 已提交值事件（工作树）

- 新增 `.on_change(fn(f64))` / `.change_command(Command)`：只在已提交值真正变化时
  通知，覆盖 `Enter`、失焦提交、`↑` / `↓` 步进与 RPC `set_value` / `step`。
  普通键入、退格、`Esc` 与非法/空缓冲只改编辑缓冲，不会送出半成品数字。
- 新增 `.on_submit(fn(f64))` / `.submit_command(Command)`：`Enter` 确认时触发；
  有缓冲时必须合法，无缓冲时确认当前值；即使值没变也确认。失焦只提交值变化，
  不算显式提交；自动重复的
  `Enter` 被重复键规则吞掉。
- 原 `.command(Command)` 保留为 `.change_command()` 的兼容别名；命令参数统一为
  `{"value": f64}`。程序侧 `set_value()` 不触发回调/命令，RPC / 无障碍
  `set_value` 仍然通知。
- 修正步进粒度：一次 `↑` / `↓` 若先采纳编辑缓冲再步进，只通知最终值一次；
  旧路径可能先发中间值再发最终值。
- 新增 5 条单测，`cargo test -p y901-widgets --lib` 为
  **226 passed / 0 failed / 1 ignored**；Windows 全量为
  **1692 passed / 0 failed / 77 ignored / 229 targets**，
  `--include-ignored` **1769 passed**，inventory **206 binaries / 1763 tests**。
- Linux 完整 11 步验收全 `EXIT_0`：**1652 passed / 40 ignored / 229 targets**，<!-- counts-exempt -->
  `real_window` **25 + 2 ignored**，golden **37 passed**，AT-SPI **61 + 1 doctest**，
  workspace clippy 0 warning。证据
  [linux-verify-input-events-2026-12-04.log](evidence/cross-platform/linux-verify-input-events-2026-12-04.log)。

### 2026-12-04 TextInput / TextArea 变更与提交事件（工作树）

- 两个文本控件新增 `.on_change(fn(&str))` / `.change_command(Command)`：
  在事件处理完成后统一通知真实文本变化；覆盖键入、粘贴、剪切、退格/删除、
  撤销/重做、IME 提交、Tab 缩进、自动缩进与 RPC/无障碍写入。
- 新增 `.on_submit(fn(&str))` / `.submit_command(Command)`：
  `TextInput` 按 `Enter` 提交且不插入换行；`TextArea` 按 `Ctrl+Enter` 提交，
  普通 `Enter` 仍插入换行；自动重复的提交键被重复键规则吞掉。
- 命令参数统一为 `{"text", "len", "cursor", "anchor"}`，应用可在
  `Host::command` 中直接消费全文，不再需要每帧复制并比较输入框文本。
- 通知边界只跟随真实编辑：光标移动、选区变化、滚动与换行/行号/密码模式
  切换不触发；程序侧 `set_text()` / `clear()` 不触发，避免应用回写自身状态
  时收到伪事件；密码模式回调拿到原文，渲染与语义仍打码。
- 实现使用独立的 `text_epoch`：事件主体在一次性闭包中执行，返回后比较计数，
  再统一回调/发命令。这样所有编辑路径共享一个通知出口，`version` 因显示模式
  变化而递增时不会被误判成文本变化。
- 新增 6 条单测，覆盖回调/命令参数、光标移动不触发、Enter 与 Ctrl+Enter
  分流、撤销、RPC 写入与程序侧回写不回声；`cargo test -p y901-widgets --lib`
  定向全绿。
- Windows 全量 **1687 passed / 0 failed / 77 ignored / 229 targets**，
  `--include-ignored` **1764 passed**，inventory **206 binaries / 1758 tests**。<!-- counts-exempt -->
- 完整门禁 `GATE OK (CACHED DB 0.5d; offline audit)`，证据
  [gate-v0.10.0-text-events-2026-12-04.log](evidence/gate-v0.10.0-text-events-2026-12-04.log)。
- `list_view.rs` / `table.rs` 示例的实时过滤改为 `change_command` 驱动，应用在
  `Host::command` 中拿到全文，不再在 `idle` 里复制并比较搜索框文本。

**0.9.0 发布重点（历史）**：终端已整体并入既有 **`y901-extras`**，没有新增
`y901-terminal`。默认 `y901` 是通用 GUI 门面，`cargo tree -p y901 -e normal`
不含 `y901-extras` / `portable-pty` / `crossbeam-channel` / `filedescriptor`；
只有启用 `terminal`（兼容别名 `extras`）后才暴露 `y901::terminal` 与
`y901::extras`。`y901-core` 只保留 `IntervalSet` 与 `char_width`，渲染层不再引用
终端 `Grid`。结构测试、CI 与门禁共同守卫这条边界。0.9.0 发布时 Windows 计数是
**1692 passed / 0 failed / 77 ignored / 229 targets**，`--include-ignored`
**1769 passed**，inventory **206 binaries / 1763 tests**。
当时 Linux 全量 **1652 passed / 40 ignored / 229 targets**、11 步 `EXIT_0`，`real_window`
**25+2 ignored**；
`y901-render --features shaping --lib` 定向 **142 passed / 1 ignored**；真实 Chrome
21 步 smoke 与 WebGL2/2D 对拍也已在终端拆分后复跑通过；完整 Windows 门禁
`GATE OK`（在线 advisory DB，0 漏洞），像素哈希与 wasm 体积均稳定；Firefox / WebKit
矩阵 PASS；12/12 个 crate 打包检查通过。

### 2026-12-04 Table v2 列宽拖拽（工作树）

- 表头相邻列边界可拖拽，按总宽不变重分配；`Cursor::ResizeHorizontal` 接入真实
  命中链，支持指针捕获、DPI 缩放和最小/最大宽度。
- `TableColumn` 新增 `resizable` / `min_width` / `max_width` 字段与 builder；
  `Table` 新增 `set_column_width()` / `column_widths()` / `reset_column_widths()` /
  `column_resize_command()`。命令参数为 `{"column","width","next_width"}`（逻辑像素）。
- `Alt+←` / `Alt+→` 提供键盘等价操作；零位移点击不改变列宽、不触发排序。
  手工列宽在窄窗口下按比例压缩，避免右侧列静默消失。
- 新增 5 条表格单测（含 `Alt` 键盘路径）与 1 条真实 `UiTree` 光标命中测试；
  `crates/y901-shell/examples/table.rs` 已展示调用方式。

### 2026-12-04 Table v2 多键排序（工作树）

- `.multi_sort(true)` 让表头点击与 `Enter` 追加 / 切换排序键；同列按升序 → 降序 →
  移除循环，完全相等的行保持原顺序。
- `set_sort_keys()` / `sort_keys()` / `clear_sort()` 提供完整键链读写；越界、不可排序
  或重复键会整次拒绝。关闭多键手势时只保留主键，避免隐藏排序继续生效。
- `sort_command()` 继续用 `column` / `descending` 描述主键，并新增按优先级排列的
  `sort_keys` 数组；表头为每个排序列画方向三角和优先级序号。
- 新增 6 条表格单测，覆盖稳定多键比较、非法键链、表头循环、命令链路、`Enter`
  追加和语义 `sort_keys`。
- Windows 完整门禁 `GATE OK`：**1659 passed / 0 failed / 77 ignored / 229 targets**，
  `--include-ignored` **1736 passed**，inventory **206 binaries / 1730 tests**；
  证据 [gate-v0.10.0-multisort-final2-2026-12-04.log](evidence/gate-v0.10.0-multisort-final2-2026-12-04.log)。
- Linux 完整 11 步验收全 `EXIT_0`：**1620 passed / 40 ignored / 229 targets**，
  `real_window` **25 + 2 ignored**；证据
  [linux-verify-multisort-2026-12-04.log](evidence/cross-platform/linux-verify-multisort-2026-12-04.log)。<!-- counts-exempt -->

### 2026-12-04 Table v2 程序化行过滤（工作树）

- `Table` 新增 `set_visible_rows()` / `set_row_visible()` / `show_all_rows()` /
  `row_visible()` / `visible_len()` / `row_filter_active()`；应用计算数据行下标，
  控件不持有业务谓词。
- 过滤只影响可见集合、焦点导航、虚拟滚动与无障碍虚拟行，不改 `rows`；多键排序在
  可见行上继续生效。被过滤掉的选中行从集合移除，`set_rows()` 真正换数据时清除旧过滤。
- 全部行隐藏是合法状态：表头仍可点击 / `Enter` 排序；`set_visible_rows(空集合)`
  表示空结果，`show_all_rows()` 恢复全部。语义属性新增 `visible_rows` / `filtered`。
- `visible_indices()` 返回当前排序与过滤后的数据下标切片；`data_index_at()` /
  `display_index_of()` 做显示位置与数据下标双向换算，隐藏行和越界值返回 `None`。
- 新增 5 条表格测试，覆盖几何、键盘导航、非法集合、单行开关归一化、排序保留、
  数据刷新清过滤与零可见行排序。

### 2026-12-04 Table v2 多选（历史阶段）

- `Table` 新增 `multi_select(true)` / `set_multi_select()` / `select_many()` /
  `selected_indices()` / `is_selected()` / `selection_len()` / `anchor_index()` /
  `clear_selection()`。选择集合保存数据下标，排序不漂移，过滤隐藏行自动移除。
- 指针手势：单击替换、`Ctrl+单击` 切换、`Shift+单击` 按**可见顺序**选择锚点到目标、
  `Ctrl+Shift+单击` 追加范围。键盘手势：`Space` 切换活动行、`Ctrl+A` 全选可见行、
  `Shift+方向键/Home/End/PageUp/PageDown` 扩展范围。
- `selected_index()` 保持活动行语义（焦点 / 锚点）；Ctrl+取消选择后活动行可以不在
  集合里，与桌面文件列表一致。`select()` 仍是单选入口，关闭多选会收缩集合。
- 选择命令保留 `row`，新增 `rows` 数组与 `selected_count`；无障碍虚拟行改用
  `Semantics::selected` 报真实状态，容器新增 `selected_count` / `multi_select`。
- `UiEvent::MouseDown` / `MouseUp` 新增 `modifiers` 字段；Win32 / X11 / Web 都从
  原生事件读取修饰键，Ctrl/Shift+点击不依赖键盘事件先到达。下游结构体字面量需补
  字段，逐字段 `match` 需加 `..`。
- 顺带修复 Win32 Space：`VK_SPACE` 现在映射为 `Key::Char(' ')`，并丢弃紧随的重复
  `WM_CHAR(' ')`。按钮 / 复选框 / 表格的 Space 键盘激活在桌面上真正可用，文本控件
  仍只插入一个空格。
- 新增 5 条表格多选测试与 1 条 Win32 Space 回归测试；全量 workspace 实测
  **1670 passed / 0 failed / 77 ignored / 229 targets**，<!-- counts-exempt -->
  `--include-ignored` **1747 passed**，inventory **206 binaries / 1741 tests**。<!-- counts-exempt -->
  `crates/y901-shell/examples/table.rs` 已展示多选。
- Linux 完整 11 步验收全 `EXIT_0`：**1630 passed / 40 ignored / 229 targets**，<!-- counts-exempt -->
  `real_window` **25 + 2 ignored**，golden **37 passed**，AT-SPI **61 + 1 doctest**，
  X11 GPU **4/4**，protocol/resize **10/10**。证据
  [linux-verify-table-multiselect-2026-12-04.log](evidence/cross-platform/linux-verify-table-multiselect-2026-12-04.log)。

### 2026-12-04 ListView 多选（历史阶段）

- `ListView` 新增 `.multi_select(true)` / `set_multi_select()` / `select()` /
  `select_many()` / `selected_indices()` / `is_selected()` / `selection_len()` /
  `anchor_index()` / `clear_selection()`。集合保存行下标，与活动行分离。
- 指针手势：单击替换、`Ctrl+单击` 切换、`Shift+单击` 按锚点选择连续范围、
  `Ctrl+Shift+单击` 追加范围；键盘支持 `Space` 切换活动行、`Ctrl+A` 全选、
  `Shift+方向键/Home/End/PageUp/PageDown` 扩展范围。
- `selected_index()` 仍是活动行；Ctrl+取消选择后它可以不在集合里。完整集合用
  `selected_indices()` 读取。`select()` 始终是单选语义，关闭多选会收缩到活动行。
- 新增 `on_selection_changed` 回调 `(活动行, 完整集合)`；旧 `on_row_selected`
  继续只报活动行。可见虚拟行改用 `Semantics::selected` 报真实状态，容器新增
  `selected_count` / `multi_select`；活动行滚出可见区后清除悬空的
  `active_descendant`。
- 新增 5 条 ListView 多选单测，覆盖 API 拒绝语义、指针修饰键、键盘手势、
  回调/无障碍状态与活动项可见性；不新增测试目标。
- Windows 全量实测 **1675 passed / 0 failed / 77 ignored / 229 targets**，<!-- counts-exempt -->
  `--include-ignored` **1752 passed**，inventory **206 binaries / 1746 tests**。<!-- counts-exempt -->
- Linux 完整 11 步验收全 `EXIT_0`：**1635 passed / 40 ignored / 229 targets**，<!-- counts-exempt -->
  `real_window` **25 + 2 ignored**，golden **37 passed**，AT-SPI **61 + 1 doctest**，
  X11 GPU **4/4**，protocol/resize **10/10**。证据
  [linux-verify-listview-multiselect-2026-12-04.log](evidence/cross-platform/linux-verify-listview-multiselect-2026-12-04.log)。

### 2026-12-04 ListView 程序化行过滤（工作树）

- `ListView` 新增 `set_visible_rows()` / `set_row_visible()` / `show_all_rows()`；
  传入数据下标，越界或重复下标整次拒绝，空集合表示全部隐藏。
- 过滤只改变显示顺序：内部维护 `order[display] = data` 与可见行前缀和，
  `visible_range()` 返回显示区间，`data_index_at()` / `display_index_of()`
  提供双向换算；`painter` / `row_labeler` / `row_height_provider` 仍接收数据下标。
- 选中集合、活动行、Shift 锚点与悬停行始终使用数据下标；被过滤隐藏的行会自动
  从这些派生状态中移除。全部隐藏时列表不可聚焦、内容高度归零；`set_len()`
  表示数据被替换，会清除旧过滤掩码。
- 无障碍虚拟项按显示顺序报 `posinset` / `setsize`，容器语义新增
  `visible_rows` / `filtered`；活动行按数据 id 保持 `active_descendant`，
  滚出可见区或隐藏后不会留下悬空引用。
- 新增 6 条 ListView 单测，覆盖显示/数据下标与几何、非法集合与单行开关归一化、
  选择清理、指针/键盘可见顺序、语义位置与动态行高。Windows 全量
  **1681 passed / 0 failed / 77 ignored / 229 targets**，`--include-ignored`
  **1758 passed**，inventory **206 binaries / 1752 tests**。
- Linux 完整 11 步验收全 `EXIT_0`：**1641 passed / 40 ignored / 229 targets**，
  `real_window` **25 + 2 ignored**，golden **37 passed**，AT-SPI **61 + 1 doctest**，
  X11 GPU **4/4**，protocol/resize **10/10**。WSL + llvmpipe 必须设置
  `LIBGL_ALWAYS_SOFTWARE=1`，否则 D3D12 EGL 退出会 SIGSEGV。证据
  [linux-verify-listview-filter-2026-12-04.log](evidence/cross-platform/linux-verify-listview-filter-2026-12-04.log)。
- Windows 完整门禁 `GATE OK`：fmt / inventory / clippy（0 warning）/ 像素哈希
  `0xF7455CCE7781A864` / wasm **499,390 B** / doc 数字全部通过；audit 在在线
  advisory DB 刷新失败后使用 0.5 天缓存库，0 漏洞、7 条允许 warning。证据
  [gate-v0.10.0-listview-filter-2026-12-04.log](evidence/gate-v0.10.0-listview-filter-2026-12-04.log)。
- `0.10.0` 发布就绪自动项全部 PASS：packaging 12/12、`cargo deny`、
  `cargo semver-checks`（基线 `v0.9.0`）均通过；仅剩工作区提交、`v0.10.0` tag
  与 crates.io 上传三项授权阻塞。证据
  [release-readiness-v0.10.0-listview-filter-2026-12-04.log](evidence/release-readiness-v0.10.0-listview-filter-2026-12-04.log)。
- 新增 `crates/y901-shell/examples/list_view.rs`：虚拟列表、实时搜索过滤、多选
  与状态栏；`table.rs` 示例补上实时行过滤，演示过滤与多键排序共存。README 的
  示例索引与数量已同步，`docs/FRAMEWORK.md` 增加 `row_labeler` 与示例入口。
- 修复 Linux 并行全量时 `present_after_resize_paints_the_new_area` 的跨 X 客户端
  像素回读时序抖动：由单次 `GetImage` 改为有限重试，同时保留“最终必须画上”的
  断言；单测反复运行与完整 Linux 11 步复跑均通过。

### 2026-12-04 X11 原生弹层键盘抓取

- 新增 `GrabKeyboard` / `UngrabKeyboard`（opcode 31 / 32）的协议编码与
  `Connection::grab_keyboard` / `ungrab_keyboard`。原生弹层的事件掩码加入
  `KeyPressMask` / `KeyReleaseMask`；弹层连接收到按键后不自行维护焦点，而是把
  keycode / state 通过 `PopupInput::Key` 交回主窗口。
- 主窗口抽出 `filter_ime_key` 与 `map_key_event`，主连接和弹层连接共用同一套
  keymap、IME 过滤、重复键判定与 `RawEvent` 映射。弹层按键显式禁止触发
  borderless fullscreen 的 Esc 退出逻辑，菜单里的 Esc 仍交给控件关闭菜单。
- 指针与键盘各自持有独立的抓取退避状态：成功后重置，失败后 100ms 起、每次翻倍、
  封顶 2s；只打印第 1 次和每 8 次失败。任一路冲突都不销毁弹层，外部释放后
  自动恢复；关闭时先 `UngrabKeyboard`，再 `UngrabPointer`。
- 主窗口 `FocusOut` 会清空 `pressed_keys` 与 `last_release`，防止失焦期间
  丢失 KeyRelease 后把重新聚焦的第一次按键误判为自动重复；真 X11 焦点用例
  已断言首次按下为 `repeat=false`。
- 真 Xvfb 用例覆盖：打开后两路抓取都被持有、观察连接无法抢走任一路、合成
  `KeyPress('a')` / `KeyRelease('a')` 回灌为主窗口 `KeyDown` / `KeyUp`、关闭后
  两路抓取都可重新取得；冲突用例同时抢占两路，释放后两路都自动恢复。
- 完整 `real_window` 为 **25 passed / 2 ignored**；WSL X11
  `clippy --all-targets -- -D warnings` 通过；Linux 完整验收 11/11 步 `EXIT_0`。
  证据
  [linux-x11-native-popup-keyboard-2026-12-04.log](evidence/cross-platform/linux-x11-native-popup-keyboard-2026-12-04.log)、
  [linux-verify-table-resize-2026-12-04.log](evidence/cross-platform/linux-verify-table-resize-2026-12-04.log)、
  [clippy-x11-native-popup-keyboard-2026-12-04.log](evidence/clippy-x11-native-popup-keyboard-2026-12-04.log)、
  [linux-x11-focus-key-reset-2026-12-04.log](evidence/cross-platform/linux-x11-focus-key-reset-2026-12-04.log)、
  [clippy-x11-focus-key-reset-2026-12-04.log](evidence/clippy-x11-focus-key-reset-2026-12-04.log)。

### 2026-12-03 X11 原生弹层指针抓取（历史）

- 原生弹层在独立 X11 连接上调用 `GrabPointer`，只抓
  `ButtonPress` / `ButtonRelease` / `PointerMotion`，键盘与 IME 焦点仍留在主窗口。
  弹层窗口内外的指针事件都被换算回主窗口客户区，因此菜单外点击、拖出表面后的
  释放仍进入同一棵 `UiTree`。
- `XGrabPointer` 的完成状态按协议区分：`Success` 才记录为已抓取；
  `AlreadyGrabbed` / `NotViewable` / 其它状态只打印诊断并继续显示弹层，
  不把原生表面整体回退成 Overlay。销毁时先 `UngrabPointer`，再释放 GC 与窗口。
- 真 Xvfb 用例新增两条断言：观察连接无法抢走弹层抓取；弹层关闭后可重新取得
  抓取。另新增“抓取冲突仍显示”降级用例和弹层外负坐标回灌断言；
  `real_window` 为 **25 passed / 2 ignored**，X11 `clippy --all-targets -- -D warnings`
  通过。
- 完整 Linux 验收 11/11 步 `EXIT_0`，当时全量 **1606 passed / 40 ignored /
  229 targets**。<!-- counts-exempt --> 证据
  [linux-x11-native-popup-grab-2026-12-03.log](evidence/cross-platform/linux-x11-native-popup-grab-2026-12-03.log)、
  [linux-clippy-x11-native-popup-grab-2026-12-03.log](evidence/cross-platform/linux-clippy-x11-native-popup-grab-2026-12-03.log)。

### 2026-12-04 X11 原生弹层抓取冲突自动恢复（历史；指针与键盘已在键盘抓取记录中统一实现）

- 抓取失败不再永久停留在“未抓取”状态：首次重试间隔 100ms，之后每次翻倍，
  封顶 2s；`poll()` 在未持有抓取且重试到期时先调用 `try_grab_pointer()`，
  再读取弹层事件。成功抓取后清除重试截止时间、把退避重置为 100ms，并在
  曾失败后打印“重新取得指针”。
- 冲突可能长期存在，诊断日志只记录第 1 次和每 8 次失败，避免每 2s 刷屏；
  弹层在此期间照常显示并接收自身窗口事件，不回退成窗口内 Overlay。
- 真 Xvfb 用例 `native_popup_degrades_when_pointer_is_already_grabbed`
  已扩展：外部连接先抓取时弹层仍显示并跳过全局抓取；外部释放后循环
  `poll(0)` + 10ms sleep，断言弹层自动恢复抓取，且观察连接再次抓取必须得到
  `AlreadyGrabbed`。
- 2026-12-04 的 9 步 Linux 快速复验（WSL2 + Xvfb + llvmpipe，
  `-IsolatedTarget`）全部 `EXIT_0`，`real_window` **25 passed / 2 ignored**；
  该轮不是完整 11 步，不替换全量计数。证据
  [linux-verify-2026-12-04.log](evidence/cross-platform/linux-verify-2026-12-04.log)。

### 2026-12-03 X11 原生弹层首切片（历史；指针与键盘 grab 均已补齐）

- `PopupHosting::NativeWhenClipped` 在 X11 走独立 `override-redirect` 顶层窗口：
  独立连接、GC 与 `SoftBackend`，不参与窗口管理器，也不复制第二棵控件 / 语义树。
  只有最上层、非模态且自然摆放越出客户区的浮层才进入这条路径；默认 Overlay、
  模态框与其它浮层不变。
- 位置用 `TranslateCoordinates` 从主窗口客户区换算到根窗口；`Expose` 与移动 /
  缩放驱动重绘。鼠标移动 / 按下 / 释放 / 滚轮换算回客户区坐标后进入同一事件
  队列；主窗口失焦由 `after_frame` 调 `close_native_popups()`，不误关窗口内
  Overlay。主连接空闲等待时按 ≤8ms 切片轮询弹层连接；同步失败销毁表面并回退
  Overlay。
- 该切片当时把真 X server 测试扩展为 **24 passed / 2 ignored**，覆盖独立窗口身份、
  位置、鼠标回灌、失焦关闭和资源清理；弹层模块另有 2 条单元测试。
  `gpu_scene_x11` 合入后 **4/4**，X11 `clippy --all-targets -- -D warnings` 通过。
  当时 Linux 全量为 **1603 passed / 40 ignored / 229 targets**、11/11 步 `EXIT_0`。
- 该切片当时没有 `XGrabPointer` / `XGrabKeyboard`、独立键盘焦点或独立
  无障碍窗口；窗口外点击关闭依赖主窗口 `FocusOut`；跨窗口拖拽与同时多个原生
  浮层未覆盖。`XGrabPointer` 与 `XGrabKeyboard` 现已补齐；Web 仍无独立
  OS 弹层。证据
  [linux-x11-native-popup-2026-12-03.log](evidence/cross-platform/linux-x11-native-popup-2026-12-03.log)、
  [linux-clippy-x11-native-popup-2026-12-03.log](evidence/cross-platform/linux-clippy-x11-native-popup-2026-12-03.log)、
  [linux-x11-native-popup-gpu-2026-12-03.log](evidence/cross-platform/linux-x11-native-popup-gpu-2026-12-03.log)。

### 2026-12-03 Web ARIA treeitem 默认激活（历史）

- `data-y901-actions` 现在由公共 ARIA 映射写出，保留语义动作声明顺序；它让
  Web 委托能区分“树项显式声明 expand/collapse”与“角色看起来可展开”的猜测。
- 容器委托仍先投 `click`，虚拟行 / 单元格由控件 `a11y_virtual_event` 翻译；
  仅 `treeitem` 且 `aria-expanded` + 显式 `expand` / `collapse` 时追加动作。
  `aria-disabled` 节点完全忽略。DOM 焦点不搬离 IME 桥。
- `y901-a11y` 58 passed；`y901-backend-web --features a11y` 109 lib + 8 golden；
  workspace 1643 passed / 1720 include-ignored / inventory 206 binaries /
  1714 tests。真实 Chrome 的 `collections` 步骤实测
  `expand click → collapse click`、可见项 2→4→2、`activeElement=y901-ime`；
  证据
  [web-smoke-tree-aria-final-2026-12-03.log](evidence/cross-platform/web-smoke-tree-aria-final-2026-12-03.log)。
- 边界没变：浏览器 DOM 没有独立 focus / expand / scroll / set_text AT 动作事件，
  本轮只扩展了 treeitem 的默认激活，不冒充真人读屏器或可编辑镜像验收。
- Linux 复验：WSL2 + Xvfb + llvmpipe（`LIBGL_ALWAYS_SOFTWARE=1`）11/11 步
  `EXIT_0`，当轮全量 **1600 passed / 40 ignored / 229 targets**（X11 弹层合入后
  为 **1603 passed / 40 ignored / 229 targets**）；
  `gpu_scene_x11` **4/4**、`protocol_and_resize` **10/10**。Firefox / WebKit
  矩阵复验 PASS，但 treeitem 默认展开/折叠仍只有 Chrome/CDP 覆盖。证据
  [linux-verify-2026-12-03.log](evidence/cross-platform/linux-verify-2026-12-03.log)、
  [linux-x11-tree-aria-gpu-2026-12-03.log](evidence/cross-platform/linux-x11-tree-aria-gpu-2026-12-03.log)、
  [web-cross-browser-2026-12-03-tree-aria-final.log](evidence/cross-platform/web-cross-browser-2026-12-03-tree-aria-final.log)。

### 2026-12-03 三平台 GPU 场景（历史）

- Win32 设备丢失修复：D3D11 图片纹理现在保留 CPU RGBA 阴影、原 `TextureId`
  与引用计数；`Gfx::rebuild` 只释放旧 GPU 句柄，然后在新设备上按原 id 恢复。
  普通 `Image` 与 `from_texture` 共享纹理都无需重新上传；恢复失败会在后续帧重试。
  新增 2 条真实设备重建回归，证据
  [win32-image-device-rebuild-2026-12-03.log](evidence/win32-image-device-rebuild-2026-12-03.log)。
- `y901-render::GpuScene` / `GpuCanvas` 现在同时服务 Windows D3D11、Linux/X11
  EGL/GLES3 与 Web WebGL2：96 字节实例、图集/图片按纹理切批，字段布局与
  D3D11 一致；字体解析和字形覆盖度仍由 CPU 光栅化进共享图集。
- X11 通过运行期 `dlopen` 使用系统 EGL/GLES3，首帧惰性初始化；surface resize
  重建，GPU 提交失败在本帧丢弃 GPU 状态并整窗回退 `SoftBackend` +
  MIT-SHM/PutImage。WSLg 的 Mesa D3D12 默认禁用（`Y901_ALLOW_WSL_D3D12=1`
  可显式放行）；真实 Xvfb + llvmpipe 的 `gpu_scene_x11` 已通过。
- Web 的 `webgl` feature 已从“纹理上屏”升级为实例化场景。无 WebGL2 上下文 →
  Canvas2D；场景 shader/资源失败 → 保留同一上下文的 BGRA 纹理上屏；运行期
  上下文丢失 → 本帧 CPU + 纹理上屏，恢复后重建资源、重传图片纹理并回到场景。
- X11/Web 的实例缓冲上传已改为零拷贝：直接借用 `GpuInstance` 的 96 字节连续
  `repr(C)` 布局上传，不再逐实例展开到临时 `Vec<f32>`；批次遍历改用无分配的
  `batches_iter`，不再每帧创建批次 `Vec`。真实 Chrome smoke 与 WSL Xvfb +
  llvmpipe `gpu_scene_x11` 均保持像素一致；证据
  [web-smoke-2026-12-03-batch-iter.log](evidence/web-smoke-2026-12-03-batch-iter.log)、
  [linux-x11-batch-iter-2026-12-03.log](evidence/cross-platform/linux-x11-batch-iter-2026-12-03.log)。
- Win32 批次规划与脏区遍历也不再每帧分配：`build_batches` 写入复用
  `Vec<Batch>`，纯函数 `plan_batches` 用单测钉死 gap → image → gap 顺序、
  零长度标记与容量复用；`render_batched_timed` 直接借用 `self.dirty`，不再
  `clone` 成临时 Vec。`Y901_NO_IMAGE_BATCH` 与 `Y901_GAMMA_AB` /
  `Y901_SCISSOR_TEST` / `Y901_SNAPSHOT` 改为 `OnceLock` 进程级缓存。X11 批次
  统计复用同一次 `batches_iter`，不再为计数收集 Vec。Windows **1643 passed**
  / `--include-ignored` **1720 passed**；Linux 全量 **1598 passed**，11/11 步
  `EXIT_0`。证据
  [win32-hotpath-reuse-2026-12-03.log](evidence/win32-hotpath-reuse-2026-12-03.log)、
  [linux-verify-hotpath-reuse-llvmpipe-2026-12-03.log](evidence/cross-platform/linux-verify-hotpath-reuse-llvmpipe-2026-12-03.log)。
- 全部 `www/*.html` 的 JS / WASM / 字体 URL 缓存戳统一为
  `gpu-scene-20261203`，避免已访问过旧包的浏览器继续命中旧 WASM。
- 探针新增 `webglSceneReady` / `webglSceneError` / `webglSceneDisabled` /
  `gpuFrames` / `gpuInstances` / `gpuDrawnInstances` / `gpuBatches` /
  `gpuAtlasBytes`，以及上下文丢失/恢复/重建计数。GPU 统计在成功出口保留真实
  值，CPU `finish()` 不再把它们清零。
- 最新真实 Chrome smoke **PASS**：`gpuFrames=5 instances=157 drawn=157
  batches=1 atlasBytes=616 lost=1 restored=1 rebuilds=1`；恢复前后截图显著差异
  **1.70%**、WebGL2/2D **1.92%**；专项页 `webgl-batches.html` 实测
  `batches=5 drawn=74`，多纹理 WebGL2/2D 差异 **1.3646%**（单通道容差 2、
  阈值 3%）。证据
  [web-smoke-2026-12-03-gpu-batches-final.log](evidence/cross-platform/web-smoke-2026-12-03-gpu-batches-final.log)。
  X11 定向证据
  [linux-x11-gpu-batches-final-2026-12-03.log](evidence/cross-platform/linux-x11-gpu-batches-final-2026-12-03.log)。
- X11 EGL current 生命周期修复：`eglTerminate` 后调用可选
  `eglReleaseThread`（缺失时回退 `eglMakeCurrent(NO_*)`）；每帧提交先绑定
  本窗口 context/surface，资源析构前切回自身。新增连续重建 5 窗口与双窗口
  像素隔离回归，Xvfb + llvmpipe 下 4/4 通过。
- Web 图片/图集上传瞬态失败不再禁用场景；下一帧请求全量图片重传。片元
  shader 编译失败会清理已创建的顶点 shader；图片尺寸/长度与纹理句柄在缓存前
  校验，`release_images` 前移到图集上传之前。
事件热路径又完成一轮：命中路径、`EventCtx::target` 与 `EventCtx.focus` 均改用
`UiTree` 复用缓冲，删除 `dispatch` 中重复的目标 id，并把同一坐标的命中扫描
从两次合并为一次；分配基准已从鼠标 6 次/事件降到 **0 次/事件**，有焦点场景
同样为零。`cursor_at` 进一步从全树递归改为“稠密命中 + 祖先链”：10k 节点
实测 **39.0µs → 6.7–7.3µs avg**，并收紧为不让被遮挡的兄弟节点贡献光标。
浮层子树也改从视觉最上层浮层的根做单趟递归，修复“子节点默认光标无法继承
浮层祖先”的缺口，同时保持遮挡兄弟失效。
`TextArea` 新增显式 `auto_indent(true)`（回车继承前导空格/制表符）与
`line_numbers(true)` / `set_line_numbers(bool)`（逻辑行编号、续行不重复、槽宽随位数
增长、正文/光标/IME/命中共享偏移）；行号槽支持单击选中完整逻辑行、拖拽跨行扩选，
选区包含行尾换行符（末行没有则止于文末），续行位置也映射回所属逻辑行。
`PageUp/PageDown` 按可视高度整页移动（Shift 扩选），`Ctrl+Home/End` 跳到文首/文末
（Shift 扩选）。
`wrap(false)` 关闭软换行后进入 `scroll_x` 水平滚动，`Shift+滚轮` 可横滚；
光标、点击、选区与 IME 候选点共用同一偏移。
同一帧“编辑 → 点击/方向键”先用缓存格宽重排，下一次渲染再用真实 `TextMetrics`
校准；渲染时不再每帧克隆整份编辑文本。
`rev_snapshot` 增加容量预分配与空计数器快路径，11k 节点实测从 17.8ms 降到
约 10.5ms；ignored 性能用例改为三轮最快值，阈值仍能区分 O(n²)。数字同步脚本
在 `--include-ignored` 并行失败时自动单线程重试，仍失败则中止且不写入半截计数。
`TextArea` 大文档路径又完成一轮可量化优化：光标行定位改为按行尾二分，
20k 逻辑行 / 60,001 可视行的单次定位从 **8.648µs** 降到 **16ns**；
单轮 ASCII 字符宽度缓存把重复 `measure_text` 查询收敛为“不同字符数”，
同一基准全量重排从 **13.7769ms** 降到 **6.5257ms（2.11×）**。二分按 `end`
定位以保持软换行点/换行符归上一行的语义，并用逐字节对拍锁定；比例字体
`i=4px` / `W=16px` 回归防止宽度缓存错误合并。可视行表同时复用容量。
二轮继续把词边界回退从“重新逐字符量宽”改为复用 `since_break_w`，并为纯 ASCII
逻辑行加入字节快路径；同一基准正式三轮中位数为 **4.3653ms**（4.2851 / 4.3653 /
4.5321ms），较首轮 **6.5257ms** 再降 **33.1%**。非 ASCII 行仍走完整 UTF-8
字符路径；比例字体 6 段断行回归锁定回退边界与宽度累计。
软渲染文字路径也完成一轮：`MyFontEngine` 增加 `char → GlyphKey` 与
`char → advance（字体单位）` 的 256 槽原子直映射缓存，`push_fallback` 时使缺字
键失效；sized 绘制把裁剪换算到字形外、按行切片贴图，并修正粗体右侧裁剪的切片
边界。800×600 / 8,664 字符基准从 **4.456ms**（无裁剪）降到 **1.358ms**
（−69.5%），带裁剪 **5.252ms → 1.370ms**（−73.9%）。
二轮把覆盖率→像素 LUT 按前景/透明度缓存，并让 sized 与 shaped 共用
“裁剪换算一次、按行切片”的字形贴图函数；shaped 路径不再逐像素查裁剪栈、
查图集或调用 `pack`。shaped 文本另加 64 槽有界布局缓存（完整文本 + 字号
位模式），绘制与 `measure_text` 共用成功结果；缺字体/塑形失败仍回退 cell。
三轮再加 x86_64 SSSE3 行混合：只对不透明底、普通字重的 4 像素组向量化，
非 SSSE3 / 粗体 / 部分透明目标一律回退标量；LUT 改为原地借用，裁剪区间在
一次文本绘制内复用。四轮继续收掉字形缓存热命中一次哈希查询、比例字体路径
一次无用 `cell_span` 查询与每字符一次含 mip 的 `GlyphInfo` 复制。
最终 sized 为无裁剪 **0.920ms**、带裁剪 **0.924ms**；shaped 整屏从
**32.880ms** 降到 **1.044ms**（无裁剪，−96.8%，31.5×），带裁剪
**33.525ms → 1.051ms**（−96.9%，31.9×）；单次 shaped 度量保持
**0.067µs**。SIMD 透明组的临时删除只用于测上界，已恢复；新增全裁剪区间/
溢出/粗体回退对拍与 0..=255 覆盖率逐值对拍。

**已交付（`0.8.0`）**：Web 同页多 canvas / 多 runtime 已实现并完成真实 Chrome
验收；DOM 层已加入高频 `pointermove` 队尾合并（连续 move 只保留最新坐标，按钮 /
键盘事件顺序不变），以及同帧 `wheel` 队尾合并（同坐标、同修饰键累加 delta，
不跨按钮或键盘事件），真实 Chrome 分别验证 48→1 与 32→1。旧单实例入口与 DOM id
不变；新增 `y901_start_on` /
`y901_shell::create_runtime_on`、实例级探针与 `y901_dispose_instance`。
`www/multi.html` + CDP `multi` 覆盖双实例输入、ARIA 命名空间、事件探针、
重复挂载拒绝、单实例销毁与 canvas 重挂载。完整 smoke 已扩为二十一步并全绿，
其中 WebGL2 步骤还覆盖运行期上下文丢失/恢复：资源重建、恢复帧整帧上传、
恢复前后截图逐像素一致。证据见
`docs/evidence/cross-platform/web-smoke-2026-12-01-webgl-context-recovery.log`；
跨浏览器矩阵新增 `scripts/web-cross-browser.ps1` /
`scripts/web-playwright-smoke.mjs`；pointermove 合并后复跑 Firefox / WebKit，证据见
`docs/evidence/cross-platform/web-cross-browser-2026-12-02-pointer-fix.log`；
wheel 合并后再次复跑，证据见
`docs/evidence/cross-platform/web-cross-browser-2026-12-02-wheel-fix.log`；
Firefox / WebKit MiniBrowser 的 Fullscreen 真实点击进入/退出已纳入矩阵；
Playwright `page.evaluate` 自带瞬时激活，因此“无手势拒绝”子项明确为 SKIP，
仍由 Chrome/CDP 覆盖；
`multi` 事件探针的迟到 `keyup` 竞态已修复（先等本实例 `keyUp` 落账再抓
ArrowDown 基线，严格增量断言不变），定向 5/5 与最终完整 smoke 均通过，证据见
`docs/evidence/cross-platform/web-smoke-2026-12-01-multi.log`；
第十九步新增非安全上下文与剪贴板权限拒绝降级验收：`y901.test` 主机映射下
`navigator.clipboard` 缺失时 `execCommand` 双向回环通过；CDP 拒绝
`clipboard-read/write` 并等到用户激活过期后，`writeText` 的
`NotAllowedError` 被 Promise `catch` 接住，`unhandledrejection=0`。证据见
`docs/evidence/cross-platform/web-clipboard-degrade-2026-12-02.log`；
Promise 修复后 Firefox 159.0 / WebKit 27.2 跨浏览器矩阵复跑无回归，证据见
`docs/evidence/cross-platform/web-cross-browser-2026-12-02-clipboard-fix.log`；
最新一轮把 ARIA 镜像节点接到容器委托 `click`：动作在 DOM 回调只入队，帧首转成
`UiEvent::Action` 后投给真实控件；Chrome 19 步 smoke 与 Firefox/WebKit
`ariaActivate=save/1` 均通过，证据见
`docs/evidence/cross-platform/web-aria-activation-2026-12-02.log` 与
`docs/evidence/cross-platform/web-cross-browser-2026-12-02-aria-activation.log`；
随后新增开发者调试面：`www/debug.html`、`y901_debug_snapshot_for(id)`、
`y901_debug_set_enabled_for(id, on)` 与 `y901_debug_runtimes()`。统一快照聚合
实例 / 树摘要 / 渲染器 / 原始输入 / Host 事件 / Fullscreen / 最近帧阶段统计；
帧统计默认关闭，按需采样且关闭即清空旧样本。调试页又补上懒加载、可过滤的语义树
检查器：`y901_tree_probe_for(id)` 只在展开或手动刷新时序列化完整树，并为节点生成
`id:` / `role:` / `action:` / `state:` / `prop:` / `flag:` 标签；过滤支持空格 AND、
`#id`、`@focused`、`role:`、`action:`、`state:`、`prop:`、`tag:` 与引号值，
同时保留纯文本兜底。Console 提供 `queryTree`（字符串 / 对象 / 谓词）、
`filterTree`、`treeTags` 与 `treeHelp`；过滤器不匹配时 0 行、清空后恢复
25/25 行。进一步补上可操作语义树：点击节点后列出其显式 action，参数用 JSON 编辑，
页面按钮与 `y901Dev.dispatchTree` 都走
`dispatch_to → drain_commands → Host::command`；底层诊断导出
`y901_tree_action_for(id, node, action, args_json)` 对未知节点 / 未声明动作 / 非法
参数返回 `ok=false`，不产生副作用。真实 Chrome 实测 action 的 Host 命令恰增 1，
非法请求被拒绝且计数不变。完整 smoke 扩为二十步，证据见
`docs/evidence/cross-platform/web-debug-devtools-2026-12-02.log`；
随后补上 `ActionSpec::validate_args` 与控件声明/处理器对齐：Tabs 的 `select`
声明并消费 `index`，ContextMenu 的 `select` 真正回调菜单项动作，Alert /
EmptyState / ErrorState 的动作走与按钮相同的命令路径。真实 Chrome 新增 Tabs
缺参/错类型拒绝、合法 `index=1` 切页，以及 Overlays 带参 action 断言；证据见
`docs/evidence/cross-platform/web-param-action-2026-12-02.log`（19,555 B，
`EXIT=0`、`ESC=0`、`U+FFFD=0`）。
随后补上 Web Tick 心跳：rAF 按 `dt` 累加并广播 `UiEvent::Tick`，节拍与桌面共用
`tick_period_ms`；Spinner / Skeleton 不再停在首帧。`www/ticks.html` + CDP `tick`
验证 250ms 内 Tick / 帧 / 上传持续增长且 canvas 像素摘要变化，完整 smoke
扩为二十一步，证据见
`docs/evidence/cross-platform/web-smoke-2026-12-02-web-tick.log`（19,646 B，
`EXIT=0`、`ESC=0`、`U+FFFD=0`）。
工作树又给调试面补上容量 64 的有界事件 / 命令轨迹：`hostEvents.trace` 记录
低频键盘 / 文本 / 滚轮 / 鼠标按钮 / 焦点 / resize / action 与真实 Host 命令，
高频 `MouseMove` / `Tick` 只保留累计计数；每条带 `seq` / `category` / `name` /
截断后的 `detail`，`traceTotal` 为累计写入数。`y901_debug_clear_trace_for(id)`
与 `www/debug.html` 的清空按钮只清轨迹，不动计数或语义树。真实 Chrome 21 步
smoke 复跑 PASS（连续 `capacity + 12` 次合法 action 后仍为 64 条、`seq` 连续；
`trace-cap=64 trace-evict=OK trace-clear=OK`），证据见
`docs/evidence/cross-platform/web-smoke-2026-12-02-trace.log`（19,750 B，
`EXIT=0`、`ESC=0`、`U+FFFD=0`）；该改动当时尚未发布，现已并入 `0.9.0`
正式发布。
完整门禁同期 **GATE OK**（1578 passed / 0 failed / 71 ignored，clippy 0 警告，
像素哈希不变，audit 0 漏洞），日志 `target/gate-2026-12-02-trace.log`；
文档 / 脚本收尾后的 `-SkipTest` 快速门禁各检查项也全过。
紧接着优化上屏通道：WebGL2 路径直接上传原始 BGRA，由片元着色器交换 R/B，
CPU `pixel_convert` 为 0。2D 回退先尝试 32 位位运算，但宿主机与 Node/V8
wasm32 两边实测都更慢，已撤回为 `chunks_exact(4)` 分块逐字节交换；
1080p×200 帧微基准宿主机 **0.703 → 0.690ms/帧**，wasm32 **1.492 →
1.399ms/帧**，证据 `docs/evidence/web-bgra-swap-microbench-2026-12-02.log`
（1,081 B）。真实 Chrome 21 步 smoke 复跑 PASS，WebGL2 与 2D、以及上下文
恢复前后均 `diff_pixels=0`；Firefox 159 / WebKit 27.2 矩阵也通过两者的
WebGL2 丢失/恢复与重建。证据分别为
`docs/evidence/cross-platform/web-smoke-2026-12-02-bgra-swizzle.log` 与
`web-cross-browser-2026-12-02-bgra-swizzle.log`。`www/debug.html` 另修掉了
自动刷新覆盖“trace 已清空”状态反馈的竞态；所有页面缓存戳统一为
`bgra-swizzle-20261202`。最终完整门禁 **GATE OK (CACHED DB 0.7d; offline audit)**：
1578 passed / 0 failed / 71 ignored，clippy 0 警告，像素哈希不变，audit 0 漏洞；
日志 `target/gate-2026-12-02-bgra-final.log`（5,395 B）。
Windows 默认测试 **1578**、`--include-ignored` **1649**；Linux 全量 **1537**；<!-- counts-exempt -->
Windows 门禁与 Linux 11 步全量复验均已通过。发布说明草稿已写入
[`RELEASE_NOTES_v0.8.0.md`](RELEASE_NOTES_v0.8.0.md)，明确标注“尚未发布”；
版本升级、提交、打 tag 与 crates.io 上传仍未执行。

### 交接重点：本轮发布准备提交包含的改动

- **2026-12-02 Web Tick 心跳**：
  - `y901-runtime::runtime::tick_period_ms()` 成为桌面与 Web 共用的 Tick 节拍：
    有工作 / 刚上屏 / 有订阅者 16ms，完全空闲用 `Y901_IDLE_WAIT_MS`；
    桌面等待逻辑也把订阅者算忙，避免 Tick 标脏后白等 100ms。
  - Web rAF 循环按 `dt` 累加并广播 `UiEvent::Tick`；Spinner、Skeleton、Tooltip、
    `TextInput` 光标与 Tabs 过渡不再停在首帧。
  - 调试快照新增 `debug.ticks` / `tickPeriodMs` / `tickElapsedMs` 与
    `tree.tickSubscribers`；新增 `www/ticks.html`、`y901_start_ticks()` 与
    CDP `tick` 模式。
  - 默认 workspace **1578 passed / 0 failed / 71 ignored / 225 targets**；
    `--include-ignored` **1649 passed / 0 failed**；inventory **203 binaries /
    1643 tests**。
  - 真实 Chrome 二十一步 smoke **PASS**（19,646 B），Tick 步骤实测
    `subscribers=2 ticks=+16 frames=+16 uploads=+16 period=16ms` 且像素摘要变化；
    证据 `docs/evidence/cross-platform/web-smoke-2026-12-02-web-tick.log`。
- **2026-12-02 Web 局部光栅化**：
  - `SoftBackend::clear_rects()` 只清脏矩形到清屏色，并重置逐帧状态栈；
  - `WasmWindow::render` 局部帧不再 `invalidate_all()` + 整屏 `clear()`，
    改为“清脏区 + `tree.render` 局部重绘”；full 帧语义不变；
  - 新增 3 条测试，其中 1 条锁定“局部清屏 + 局部重绘 == 全量清屏 + 整树重绘”，
    覆盖块塌缩后暴露背景的场景；
  - 完整 workspace **1573 passed / 0 failed / 71 ignored / 225 targets**；
    `--include-ignored` **1644 passed / 0 failed**；inventory **203 binaries / 1638 tests**；
  - 真实 Chrome 二十步 smoke **PASS**，WebGL2 与 2D 仍 `diff_pixels=0`；证据
    `docs/evidence/cross-platform/web-smoke-2026-12-02-partial-raster.log`；
  - 完整门禁 **GATE OK**，像素哈希不变，wasm release **499,390 B**，在线审计 0 漏洞
    （6 条允许的 unmaintained 警告）。
- **2026-12-02 Web 脏区增量 BGRA→RGBA 转换**：
  - `Present::last` 改为 `last_bgra`；先比较 BGRA 脏区，再按 `UploadPlan`
    转换。`Skip` 零转换，`Rects` 只转换脏矩形，`Full` 才整帧转换。
  - 2D 与 WebGL2 共用同一份转换缓冲和上传计划；新增 4 条宿主机单测。
  - 完整 workspace **1570 passed / 0 failed / 71 ignored / 225 targets**；
    `--include-ignored` **1641 passed / 0 failed**；inventory **203 binaries / 1635 tests**。<!-- counts-exempt -->
    真实 Chrome 二十步 smoke
    **PASS**，WebGL2 与 2D 仍 `diff_pixels=0`；证据
    `docs/evidence/cross-platform/web-smoke-2026-12-02-dirty-convert.log`。
    完整门禁 **GATE OK**，像素哈希不变，wasm release **499,390 B**，在线审计 0 漏洞。
- **2026-12-02 Action 参数契约与控件声明对齐**：
  - `ActionSpec::validate_args(&args)` 区分无参 / 带参动作：无参保持兼容；带参要求
    `args` 是对象、含 `arg_name()` 键且类型匹配 `InputKind`，额外键允许存在。
    `y901_tree_action_for` 在 `dispatch_to` 前调用它，缺参 / 错类型 / 非法 JSON
    返回 `ok=false` 且不产生命令。
  - Tabs `select` 声明并消费 `index`；ContextMenu 只有配置 `on_select` 时才暴露
    `select`，并与菜单项共用回调；Alert / EmptyState / ErrorState 的动作改走与
    按钮相同的命令路径；Checkbox / Switch 同时接受 `click` / `toggle`。
  - 定向新增 8 条测试；默认 **1566 passed / 0 failed / 71 ignored / 225 targets**，
    `--include-ignored` **1637 passed / 0 failed**，inventory **203 binaries /
    1631 tests**。真实 Chrome 20 步 smoke 覆盖 Tabs 带参切页与 Overlay 带参
    action，证据 `docs/evidence/cross-platform/web-param-action-2026-12-02.log`
    （19,555 B，`EXIT=0`，`ESC=0`，`U+FFFD=0`）。
- **2026-12-02 Linux 全量复验**：
  - WSL2 + Xvfb 跑 `scripts/wsl-linux-verify.ps1 -Full`，11/11 步 `EXIT_0`；
    全量 **1532 passed / 0 failed / 35 ignored / 225 targets**；golden **37**、
    real_window **23+2 ignored**、AT-SPI **59+1 doctest**。
  - 证据 `docs/evidence/cross-platform/linux-verify-2026-12-02.log`
    （7,683 B，`EXIT=0`，`ESC=0`，`U+FFFD=0`）；`docs/evidence/linux-numbers.txt`
    已由脚本写回 Linux 计数 1532。
- **2026-12-02 Web 开发者统一调试面**：
  - `www/debug.html` 提供实例 / 树摘要 / 渲染器 / Fullscreen / 原始输入 /
    演示 Host 事件 / 最近帧阶段统计的统一快照；控制台 API 为
    `y901_debug_snapshot_for(id)`、`y901_debug_set_enabled_for(id, on)` 与
    `y901_debug_runtimes()`。快照 `schemaVersion=1`，明确是开发诊断面，
    不承诺业务稳定 API。
  - 语义树检查器懒加载 `y901_tree_probe_for(id)` → `UiTree::snapshot_json()`，
    为节点生成 `id:/role:/action:/state:/prop:/flag:` 与 `@focused/@disabled`
    标签；过滤支持空格 AND、`role:button`、`state:checked`、`prop:key=value`、
    `tag:...` 与引号值。action / state / prop 标签可点击过滤，保留原始 JSON。
  - Console 提供 `y901Dev.queryTree()`（字符串 / 对象 / 谓词）、
    `filterTree(string)`、`treeTags()`、`treeHelp()`；`treeView()` 也返回标签。
    自动刷新不重复序列化完整树，销毁并重挂载会清空旧视图。
  - 选中节点后面板显示 role / label / value / action 按钮与 JSON 参数框；
    `y901Dev.selectTree(id)` / `selectedTree()` / `dispatchTree(node, action, args)`
    / `lastAction()` 可驱动同一路径。`UiTree::node_semantics(id)` 搜索根树与浮层，
    `y901_tree_action_for` 只放行节点显式声明的动作，并复用正常命令与 Host 路由。
  - 帧统计默认关闭；开启后通过 `Collector::begin_frame_with(true)` 逐帧采样，
    关闭立即丢弃旧样本。`debug.input` 统计的是已经进入 `RawEvent` 队列的
    DOM 原始事件；`hostEvents` 只对 `y901_start*` 自带的演示 Host 有效。
  - 定向测试：`y901-backend-web` **79 lib + 8 golden**；
    `--features a11y` **97 + 8**；`--features webgl` **82 + 8**，均 0 failed。
    完整 Chrome smoke 扩为 **20 步 PASS**，第二十步验证 schema、runtime 列表、
    滚轮原始输入计数、统计关闭清空与重开采样，以及节点树标签、`queryTree`
    三种查询、`filterTree`、`role:` 过滤、过滤 0 行与清空恢复；再选中 `save`，
    验证 action 按钮存在、API / 页面按钮各只让 Host 命令 +1、非法节点 / 动作
    被拒绝且命令计数不变。实测 `panel:root`、25 节点 / 25 行、84 标签、
    `tree-query=12/12`、`tree-action=save:click/redraw`、`tree-ui-action=+1`。
  - 证据：`docs/evidence/cross-platform/web-debug-devtools-2026-12-02.log`
    （19,124 B）。
    这不是业务稳定契约，也不是 NVDA / 讲述人 / VoiceOver / Orca 真人读屏验收。
- **2026-12-02 Web ARIA 镜像可操作化**：
  - `AriaMirror` 在容器上挂长期存活的委托 `click`，从 `event.target` 向上
    `closest("[data-y901-id]")` 后只入队；`WasmRuntime::tick()` / rAF 在
    `frame_step` 前把动作转成 `UiEvent::Action { name: "click" }` 投给真实控件。
  - 手写绑定新增 `removeEventListener` / `Event.target` / `Element.getAttribute` /
    `Element.closest`；`dispose()` 先摘监听器再移除容器。当时只映射 `click`，
    不搬 DOM 焦点、不做文本编辑。
  - 定向测试 79 lib + 8 golden；`--features a11y` 97 + 8；`--features webgl`
    82 + 8，均全绿。
  - Chrome 程序化点击 `#y901-a11y-save` 后命令恰好 +1、`lastCommand=save`，
    `activeElement` 前后都是 `y901-ime`，镜像焦点唯一为 `save`；完整 smoke
    仍为 19 步 PASS。Firefox 159.0 / WebKit 27.2 均为 `ariaActivate=save/1`。
  - 证据：`docs/evidence/cross-platform/web-aria-activation-2026-12-02.log`、
    `docs/evidence/cross-platform/web-cross-browser-2026-12-02-aria-activation.log`。
    这不是真人读屏器验收，也未实现可编辑镜像或完整角色替换。
- **2026-12-02 Web 同帧 wheel 合并**：
  - `push_wheel` 只合并队尾连续、坐标与修饰键完全相同的 `Wheel`，delta 直接累加；
    换坐标、换修饰键或遇到按钮 / 键盘事件即停止合并，队列顺序不变。
  - 新增 2 条宿主测试；`y901-backend-web` 定向测试 78 lib + 8 golden 全绿，
    `--features a11y` 94 + 8、`--features webgl` 81 + 8 全绿。
  - 真实 Chrome 同一 task 同步派发 32 个 `wheel`，Host 恰好收到 1 个，
    合并 delta 为 `76.8000259399414`（≈ `1.2 × 32 × dpr`）；完整 smoke 仍为
    19 步 PASS，证据
    `docs/evidence/cross-platform/web-wheel-coalesce-2026-12-02.log`。
  - 合并后 Firefox 159.0 / WebKit 27.2 跨浏览器矩阵复跑无回归，证据
    `docs/evidence/cross-platform/web-cross-browser-2026-12-02-wheel-fix.log`。
- **2026-12-02 Web 高频 pointermove 合并**：
  - `push_pointer_move` 只合并队尾连续的 `RawEvent::MouseMove`，并更新为最新坐标；
    遇到 `MouseDown` / `MouseUp` / 键盘事件即停止合并，按钮操作顺序不变。
  - 新增 2 条宿主测试；`y901-backend-web` 定向测试 76 lib + 8 golden 全绿。
  - 真实 Chrome 同一 task 同步派发 48 个 `pointermove`，Host 恰好收到 1 个
    `MouseMove`；完整 smoke 仍为 19 步 PASS，证据
    `docs/evidence/cross-platform/web-pointer-coalesce-2026-12-02.log`。
  - 合并后 Firefox 159.0 / WebKit 27.2 跨浏览器矩阵复跑无回归，证据
    `docs/evidence/cross-platform/web-cross-browser-2026-12-02-pointer-fix.log`。
  - 仅合并 DOM 队列，不做跨帧采样；`cursor_at` 仍按实际派发移动做 O(n) 命中。
- **2026-12-02 Web 剪贴板降级收口**：
  - `navigator.clipboard.writeText` 现在返回 `Promise` 并挂一次性 `catch`；
    权限拒绝不会再留下 unhandled rejection。内部缓存仍先于系统写更新。
  - `clipboardnonsecure` 模式用 `http://y901.test` 验证无 `navigator.clipboard`
    时只剩 `execCommand`，强制同步失败不影响缓存，恢复后双向回环通过。
  - `clipboarddenied` 模式用 CDP 将 read/write 权限设为 denied，等待瞬时用户
    激活过期后验证真实 `NotAllowedError`；随后恢复 `execCommand` 完成真实回环。
  - 完整 smoke 十九步 PASS，证据
    `docs/evidence/cross-platform/web-clipboard-degrade-2026-12-02.log`。
    真实 Safari/macOS 与 OS 权限弹窗仍未验收。
- **2026-12-01 Web Fullscreen 真实现**：
  - `WasmWindow::set_fullscreen` 不再是默认空实现：进入调用
    `canvas.requestFullscreen()`，退出调用 `document.exitFullscreen()`；
    无用户手势或 `document.fullscreenEnabled=false` 时返回明确错误。
  - 异步 Promise 拒绝通过一次性 `catch` 写入线程本地状态，不留下 unhandled
    rejection；新增只读 `y901_fullscreen_probe()` 与 `y901_set_fullscreen(bool)`。
  - `www/fullscreen.html` + CDP `fullscreen` 模式成为 smoke 第十六步：先证明
    无手势调用被拒绝，再由真实按钮点击进入 canvas 全屏并退出。
    发布时 smoke 共 17 步，原 WebGL2 为第十七步；当前工作树已有第十八步多实例
    与第十九步剪贴板降级验收、第二十步开发者调试验收，完整 smoke 共 20 步。
  - 实测 `supported=True entered=True exited=True`，证据：
    `docs/evidence/cross-platform/web-smoke-2026-12-01-fullscreen.log`。
- **2026-12-01 表格当前单元格 Windows UIA 兜底**：
  - `Table` 新增 `active_cell_position()`；Windows UIA 未映射
    `active_descendant` 时，表格容器的 `description` 报
    “当前单元格：第 N 行，第 M 列”，只报位置、不复制单元格内容。
  - AccessKit Windows 把它映射成 UIA FullDescription 并可能发 PropertyChanged；
    这不是真正的 UIA active-descendant，也不证明 NVDA 会主动播报该变化。
  - `a11y_semantics` 覆盖初始位置、方向键移动和无活动格时清空描述。
- **2026-12-01 Web 可选 WebGL2 上屏（W1 收口）**：
  - 新增 `y901-backend-web/webgl` feature（默认 off）与 `src/webgl.rs`：
    手写 WebGL2 绑定、全屏 shader、RGBA8 纹理，`Full` / `Rects` 分别走
    `texImage2D` / `texSubImage2D`；`Skip` 不调用 GL。
  - 初始化失败自动回退 2D；运行期上下文丢失后不热切 2D，而是监听
    `webglcontextrestored`，重建 shader / program / VAO / buffer / texture，
    强制整帧上传并让静态界面重新出帧。
  - `y901_renderer_probe()` 暴露实际渲染器与上传计划；真实 Chrome 实测
    `webgl2`、首帧 `full`、空帧 `skip`、输入帧 `rects:1`。
  - 新增 `www/webgl.html`、CDP `webgl` 模式与 `web-smoke.ps1` 第十七步；
    WebGL2 截图与同页 2D 基线逐像素一致（`diff_pixels=0`）；2026-12-01
    追加 `WEBGL_lose_context` 实测 `lost=1 restored=1 rebuilds=1`，
    恢复帧 `full`，恢复前后截图 `diff_pixels=0`。
- **2026-12-01 审计 16 项修复（Web 8 / X11 6 / Win32 2）**：
  - Web：密码框聚焦时隐藏 IME 桥切成 `type=password`，切换时清空旧值；Space
    强制进入 `KeyDown` 以激活按钮/复选框；Meta/⌘ 折叠为命令修饰键；AltGr/Option
    可打印字符只走 `input`；HiDPI 页模式滚轮只乘一次 dpr；window blur/focus
    按真实焦点判断；`compositionend` 后的重复 `input` 只吞一次；
    `pointercancel` 补发对应 `MouseUp` 并清理按下原点。
  - X11：只有 `WM_PROTOCOLS + WM_DELETE_WINDOW` 才关窗，`XdndLeave` 清理拖放态；
    滚轮/侧键只把 4/5 的 press 映射为 Wheel ±120，其余忽略；补
    `FocusChangeMask` 与 IME 焦点状态；用 pressed bitmap + 最近真实释放时间识别
    keyboard repeat；`TARGETS` 属性类型改为 `XA_ATOM`；XDND 落点用
    `TranslateCoordinates` 从根坐标换到客户区。
  - Win32：`WM_CHAR` 控制字符只消费状态、不插入正文；小键盘
    `VK_NUMPAD0..9` 不再产生 `Key`，字符只由 `WM_CHAR` 提交。
  - 证据：真实 Chrome smoke、X11 `real_window` 23 项、Linux 11 步全量、
    Windows 默认与 `--include-ignored` 全量均绿；见 §7。
- **2026-12-01 读屏器 UIA 验收修复**：
  - 根 `panel` 只对 `UiTree` 根导出为 `window`，焦点进入后代后 UIA 子树不再丢失；
    `focusable()` 且未禁用的节点统一补 `focus` 动作。
  - Checkbox / Switch 处理 AccessKit 折叠后的 `click` 动作（UIA Toggle）；
    Switch 的鼠标、键盘与读屏器切换共用同一动画/命令路径。
  - RadioGroup 导出虚拟 `radio` 子节点，点击项翻译成父控件的
    `select { index }`，读屏器可逐项选择。
  - `TextLabel` 新增 `.live(LiveRegion)`，演示状态行使用 `Polite`；NVDA 2026.2
    日志已出现「已保存 1 次」。
  - 证据：`docs/evidence/cross-platform/a11y-uia-windows-2026-12-01-action-smoke.log`、
    `docs/evidence/cross-platform/a11y-nvda-windows-2026-12-01.log`；
    局限见 `docs/A11Y_ACCEPTANCE.md`（语音事件日志不等于人耳/扬声器验收）。
- **2026-12-01 实机 NVDA 音频验收**：
  - 新增 `scripts/nvda-a11y-audio-smoke.ps1` + `scripts/nvda-loopback-record.py`
    + `scripts/nvda-a11y-asr.py`：真实 NVDA、UIA 动作、默认扬声器 WASAPI
    回环、NVDA speech 事件和可选 Whisper 转写一次跑完。
  - 实测 118 s 回环 `peak≈0.973 / RMS≈0.047 / non_silent=True`，Whisper
    `large-v3-turbo` 识别出标题、保存状态、复选框、开关、滑杆
    `0.50→0.75→0.80`、数值 `42→43→44`、备注、组合框、表格、树
    「设置→配置→网络」及完整 Tab 顺序。
  - 证据：`docs/evidence/cross-platform/a11y-nvda-audio-windows-2026-12-01.log`；
    WAV/ASR JSON 留在 `target/`，不入库。静态列表的浏览模式逐项朗读、
    初始 assertive 告警时序、人耳主观自然度仍未纳入。
- **2026-12-01 审查 P1 修复**：
  - `KeyRepeat` 进入控件行为：文本输入支持长按退格/删除/导航；列表、树、标签、
    表格、滑杆、下拉、菜单栏、数字输入、单选、滚动与分隔条支持长按导航；
    Enter/Space/Escape/字符等一次性动作不会被重复触发。新增
    `crates/y901-widgets/tests/key_repeat.rs`。
  - AccessKit 出口按 `Semantics::sensitive` 脱敏：敏感文本/数值只写固定占位，
    不再经 UIA / AT-SPI 泄漏原文或 `numeric_value`；min/max/step 保留。
  - 虚拟无障碍节点可接收动作：`Widget` 新增 `a11y_virtual_parent` /
    `a11y_virtual_event`，`UiTree::dispatch_to` 支持浮层真实控件与合成节点回退，
    `a11y_focus_target` 把虚拟 id 解析到真实容器。列表、树、标签、表格、
    下拉选项、菜单、菜单栏标题、对话框按钮均已接线，新增
    `crates/y901-widgets/tests/a11y_virtual_actions.rs`。
  - Web 第二根手指也调用 `setPointerCapture`，避免画布外抬起时
    `ignored_pointers` 残留。
- `y901-a11y` 新增 `A11yDispatch` / `route_action()`，Win32 与 X11 不再丢弃
  `Focus` / `Blur` / `Expand` / `Collapse` / `Scroll*` / `SetValue`。
- Web 用 `isSameNode` 精确判断焦点是否属于本实例 canvas，并为
  `keydown` / `paste` / `compositionend` / `input` 加焦点隔离。
- Web 同步剪贴板改用 `<textarea>` 保留换行，并在复制后还原
  `document.activeElement`，避免隐藏 IME input 失焦。
- wasm 演示页的 `TextInput` 注入同一个 `WidgetClipboard::system()`（此前是
  `NullClipboard`）；CDP 用真实 Ctrl 修饰键完成 Y901 ↔ 外部输入框双向复制粘贴。
  Web pointer 层只接受主指针，第二根手指不会产生第二套 MouseDown/Move/Up。
- `Slider` 处理 `set_value` 动作（越界 clamp，缺参数 `Ignored`），新增 3 条测试。
- Web canvas 增加 `ResizeObserver`：侧栏/分栏/折叠面板改变 CSS 尺寸时也会重建
  像素缓冲并重排；observer 与闭包同寿命，`dispose()` 时先 `disconnect()`。
- Web smoke 改用 Chrome 调试端口 + `scripts/web-cdp-probe.mjs`（Node 22+ 内置
  WebSocket）验证动态尺寸；`--dump-dom` 不推进 rAF / `ResizeObserver`。
- 新增 `y901_tree_probe()` + `www/interaction.html` + CDP `interaction` 模式：
  真实点击 TextInput、键入 `Z`、Backspace，断言
  `focused=true`、`admin → adminZ → admin`。
- 新增 `y901_text_input_probe(id)` + CDP `ime` 模式：`Input.imeSetComposition("ni")`
  后断言正文仍为 `admin`、`preedit=ni`；提交 `你` 后断言
  `admin你` 且预编辑串清空。
- CDP `focus` 模式在页面外部 `<input>` 与 canvas 间真实点击切换：
  外部框 `outside → outsideX` 时 Y901 保持 `admin`，点回后 Y901 可继续输入 `adminY`。
- `RawEvent::KeyDown` 增加 `repeat`，新增 `RawEvent::KeyUp`；`UiEvent` 增加
  `KeyRepeat` / `KeyUp`。Win32 取 `lParam` bit 30，Web 读
  `KeyboardEvent.repeat` 并挂 `keyup`；X11 用 256-bit pressed 表、最近真实
  release 时间与快速重按判定区分自动重复，不再固定 `repeat=false`。
- Web canvas 接 `dragenter/dragover/drop`：`FileDrop` 同时携带桌面的 `paths` 与浏览器的
  `files`（name/size/MIME）。浏览器不提供绝对路径，框架不构造伪路径。
- CDP 新增 `keys` / `drop` 模式：实测 `keyDown=1 keyRepeat=1 keyUp=1`，
  并拖入 3 个临时文件验证元数据与状态行。
- 新增 `www/a11y.html` 与 CDP `a11y` 模式：独立构建 `--features a11y`，
  读取隐藏 DOM 与 `Accessibility.getFullAXTree`。普通 textbox 的值改走文本内容，
  范围型角色才写 `aria-valuenow` / `aria-valuetext`；实测 42 个节点、
  `application/textbox/button`、`value=adminZ`，真实焦点仍在 `y901-ime`。
  当时 smoke 为 9 步，现已扩展为全量真实 Chrome smoke。`AriaNode` 新增公开
  `text` 字段，已并入 `0.7.0` 破坏窗口。
- 新增 Web 只读**焦点代理**：从 ARIA 镜像里找 `data-y901-focused=true` 的节点，
  把可访问名字与“角色/当前值”摘要写到 IME 桥的 `aria-label` / `aria-description`。
  **不写 `value`、不改 `role`、不调用额外 `focus()`**；敏感值只显示“已隐藏”。
  Chrome AXTree 实测真实焦点由空名字变为 `textbox/用户名`、描述 `当前值：adminZ`，
  原生 value 仍为空，镜像节点仍不抢焦点。
- 敏感值在 ARIA 出口统一脱敏：textbox 只写“敏感内容已隐藏”，范围型角色不写
  `aria-valuenow`；焦点代理先判 `sensitive`、不读取 text/数值。验收页 `pass-in`
  使用真实密码模式，Chrome 实测泄露计数 0，AX 镜像/焦点描述均为占位文本。
- `TextArea` 新增 `password(bool)` / `set_password(bool)`：正文和 IME 预编辑串
  逐码点画 `*`，`Semantics::value` / `state("text")` 同步打码并置 `sensitive`；
  软换行、光标、选区与点击命中统一按 `*` 宽度计算。新增 6 条控件测试。
- 验收页再放一个多行 `TextArea::password(true)`（已知明文两行）。Chrome 实测
  `secret-note=textbox/敏感备注 sensitive=True mirrorValue='敏感内容已隐藏'
  leak=0 AX='敏感内容已隐藏'`；单行与多行明文都没有进入隐藏 DOM / AXTree。
- 新增 Web Tab / Shift+Tab 焦点遍历验收：真实 Chrome 中
  `user-in → pass-in → port-in → secret-note → Shift+Tab → port-in`，每步
  `activeElement=y901-ime`、ARIA 镜像只有唯一焦点，IME 代理和 Chrome AX 焦点同步；
  单/多行敏感值只报“敏感内容已隐藏”。
- 新增 Web 表格方向键验收：表格补可访问名称“连接历史”；焦点代理解析
  `aria-activedescendant`，在 `aria-description` 报“表格；当前单元格：…”。
  真实 Chrome 的 Tab 路径到 `history` 后验证
  `ArrowRight / ArrowDown / Home / End` 的活动格序列 `r0c0 → r0c1 → r1c1 → r0c1 → r2c1`；
  ARIA 镜像、IME 代理与 Chrome AX `activedescendant` 每步同步。
- 新增 Web TreeView / ListView 验收：`ListView` 支持 `.row_labeler(...)`，可见项输出
  `posinset/setsize`；`TreeView` 输出 `aria-selected` 且两者无选中时不生成悬空活动项。
  `www/collections.html` + CDP `collections` 模式验证 TreeView 展开/折叠与
  `↑/↓/→/←/Home/End`、ListView `↑/↓/Home/End`，每步确认真实焦点在 `y901-ime`、
  镜像仅一个焦点、IME 代理报“当前树节点/当前列表项”，AX 目标角色分别为
  `treeitem` / `listitem`。
- 新增 Web Tabs 验收：标签栏支持显式可访问名称，方向键 `←/→` 与
  `Home/End` 都移动选区；选区变化返回 `Redraw`，修复“内部 `Cell` 已变但 Web 因无脏区
  不推帧、ARIA 镜像停在旧页签”的真实浏览器缺陷。`www/tabs.html` + CDP `tabs` 模式验证
  `tablist` / `tab`、活动后代、左右循环、`Home/End`，以及 IME 代理
  “标签栏；当前标签页：…”与 Chrome AX `activedescendant` 同步。
- `UiTree::push_popup` 打开浮层后自动把焦点交给其中第一个可聚焦控件；键盘 / 文本 /
  动作事件现在路由到浮层内持有焦点的控件，浮层指针事件统一走 `finish_dispatch`，
  不再丢关闭请求、焦点请求与命令。
- ComboBox 弹层声明 `listbox`，每个选项导出 `option` 虚拟子节点并报告
  `active_descendant` / `selected` / `highlighted`；MenuBar 菜单标题导出 `menuitem`。
  AccessKit / ARIA 映射同步补齐 `ListBox` / `ListBoxOption` / `listbox` / `option`。
- 修复 ComboBox 键盘选中不回写：弹层关闭恢复焦点时，`Focus(true)` 立即吸收共享选中值
  并发出命令，不再依赖 Web rAF 不会广播的 `Tick`。回归测试覆盖“不手动 Tick 也能得到
  `selected_index=2` 与恰好一条 `index:2` 命令”。
- Menu 的 Enter 改为 `commit_selection()`（回调、命令、关浮层一次完成）；新增
  `www/composites.html` + `y901_start_composites()` + CDP `composites` 模式，
  `scripts/web-smoke.ps1` 扩展为全量真实 Chrome smoke。
- Dialog 打开时自身进入焦点路径；方向键在按钮间循环，Enter/Space 提交，
  Escape 关闭但不误发按钮命令。`Semantics::modal` 同步到 ARIA `aria-modal` 与
  AccessKit `modal`；按钮导出为 `dlg#buttonN` 虚拟子节点并用
  `active_descendant` 标记当前项。Web 后端实测“对话框；当前按钮：确定/取消”
  与 Chrome AX 的 `button` 目标一致。
- 修复 Web 右键菜单打开即关闭：`contextmenu` 监听器不再在浏览器已投递
  `pointerdown/pointerup` 后重复合成右鼠标按下/释放。修复关闭浮层后
  `tree.focus()` 指向已卸载节点：`restore_focus` 现在可回到普通树节点或另一个
  仍在的浮层，否则显式清空焦点。新增 `www/overlays.html` + `y901_start_overlays()`
  + CDP `overlays` 模式，覆盖右键菜单与 Dialog 的 Enter/Esc/焦点陷阱。
- 修复 `UiTree::set_focus` 不标脏的框架缺陷：焦点实际变化后必须同时 `invalidate`
  旧节点与新节点。此前 Web 会因 Tab 遍历没有其它脏区来源而整帧 `Skipped`，
  像素焦点与 ARIA 镜像都停旧；新增 `focus_tab` 回归测试锁定。
- ARIA 镜像节点现在都有稳定、HTML 安全的 DOM `id`（`dom_id()` 对空格/`#`/中文做单射编码），
  并映射 `aria-activedescendant` / `aria-labelledby` / `aria-describedby`；悬空引用省略。
  Chrome 实测 42 个节点、42 个唯一 id，表格活动格指向
  `y901-a11y-history_u23_r0c0` 且目标在镜像容器内；Chrome AXTree 把它识别为
  `idref` 关系，目标角色 `cell`。真实点击“保存”后 AX 焦点为 `button/保存`，
  描述含“按钮”，IME 桥原生 value 仍为空。
- 交互 e2e 抓到并修复两个只在浏览器出现的缺陷：
  `putImageData` 脏区重载漏 `dx/dy`（首次局部刷新 TypeError），
  以及 `TextBuffer` 使用 `std::time::Instant::now()`（wasm 直接 panic）；
  后者改为 `web_time::Instant`。
- 验证（该轮当时）：`cargo test --workspace` **1546 passed** / 0 failed / 71 ignored / 225 targets；
  include-ignored **1617 passed**；`combo_box` 10/10；`menu_bar` 6/6；`focus_tab` 3/3；
  `tabs` 6/6；`y901-backend-web` 的 `a11y` feature 81 单测 + 6 binding golden 全绿；
  新 `dialog_keyboard` 4/4；workspace check/clippy 通过；wasm32 检查、重建与完整
  全量真实 Chrome smoke
  （渲染 / HiDPI / ResizeObserver / 剪贴板 / 真实 Ctrl+C/V / 单双指触摸 /
  真实交互 / ARIA AXTree / Tab 遍历 /
  表格与 TreeView/ListView/Tabs/ComboBox/MenuBar/ContextMenu/Dialog 键盘与焦点）通过。
- 公开事件 API 有破坏性变化（`RawEvent::KeyUp`、`KeyDown.repeat`、`FileDrop.files`）。
  `0.7.0` 尚未发布，这些变化并入同一破坏窗口；发布前必须重跑 semver 检查并更新发布说明。
- **动作映射约定**：AccessKit 没有 Toggle/Select 动作，`toggle` / `select` /
  `dismiss` / `close` 在语义层仍折叠成 `Click`。本轮已让 Checkbox / Switch 响应
  `click`、RadioGroup 用虚拟 radio 子节点回派 `select`；新增控件若只声明语义动作
  而不在 `a11y_virtual_event` / `click` 分支接线，读屏器仍会无效果。详见
  `docs/STATUS.md` 的“续四十七”与“续六十六”两节。

---

## 2. 历史轮次（2026-11-30）到底做了什么

按提交倒序。每条都写了「为什么」和「证据在哪」，因为这些是接手后最容易被误改的东西。

### `c1b7306` Linux 验收在 Windows 上一条命令跑完
- 新增 `scripts/wsl-linux-verify.ps1`：在 WSL 里跑 `scripts/linux-verify.sh`，日志写进
  `docs/evidence/cross-platform/linux-verify-<日期>.log`（**正是 `check-release-readiness.ps1` 认的命名**）。
- 删掉 `scripts/wsl-x11-count.sh`（写死 `DISPLAY=:99`，本机已失效，曾导致 `real_window` 12 条假失败）。
- 当时实测 9 步全 EXIT_0；当前已扩为 11 步，见 §4。

### `162accb` Linux 侧补上「把文件拖进窗口」（XDND 接收端）
- 新增 `crates/y901-backend-x11/src/xdnd.rs`（协议层：原子名、`parse_uri_list`、`percent_decode`、
  `XdndStatus`/`XdndFinished` 的 32 字节构造、`XdndEnter` 解析）。
- `window.rs`：启动时 intern 11 个原子 + 写 `XdndAware = 5`；四步状态机（Enter/Position/Drop/SelectionNotify）；
  推 `RawEvent::FileDrop`（落点用最后一次 Motion 的**客户区**坐标）。
- **顺带修掉一个会关窗的严重误判**：旧代码「任何 ClientMessage 都当关窗」，而 `XdndEnter` 也是 ClientMessage。
- `decode.rs` 新增 `SelectionNotify` 变体（事件码 31）。
- **注意**：某源的协议版本 < 5 时不发 `XdndFinished`（v5 才有的回执）。

### `8c2adf7` Web 剪贴板接通（原来是 no-op 占位）
- 新增 `crates/y901-backend-web/src/web_clipboard.rs`：thread-local 缓存 + 同步写。
- **时序是整个设计的关键**（写在模块文档里，别「优化」掉）：
  - 读 Ctrl+V：`paste` 事件在 `keydown` 默认动作里触发，**早于**框架把 `KeyDown` 排到下一帧派发 ⇒ 控件读缓存时内容已就位；
  - 写 Ctrl+C：`copy` 事件**早于**控件执行（那时它还没有选区文本）⇒ 必须在 `set_text` 里用
    临时 `input` + `select()` + `execCommand("copy")` **当场同步写**，失败回退 `writeText`。
- `y901-shell` 的 wasm 分支 `WasmClipboard` 把它接成 `Clipboard` trait；`wasm_entry.rs` 加了
  `y901_clipboard_probe()`（验收探针，不是业务 API）。

### `7e62f43` Web 首次端到端（真浏览器）
- 新增 `scripts/web-smoke.ps1` + `scripts/png-stats.py` + `www/smoke.html`。
- 三条断言：主页面 **PAINTED**（800×600 非背景像素 100%）、HiDPI（CSS 400×300 + dpr=2 → `canvas=800x600`）、
  剪贴板链路（合成 `paste` → 探针回读 `PASTED-8731`）。
- **做过反证**：把页面换成无 canvas 的空白页 → `VERDICT: BLANK` + EXIT 1。

### `7884d34` Web 后端三件「能感觉到」的事
- **指针捕获**：`mouse*` → Pointer Events + `setPointerCapture`（拖出画布仍收 move/up）；
  `pointercancel` 补一个 `MouseUp`（触摸被系统手势抢走时浏览器不发 `pointerup`）。
- **HiDPI**：读真实 `devicePixelRatio`；`canvas.width = CSS × dpr`，布局用设备像素，
  `soft.set_dpi_scale(dpr)`，指针/滚轮坐标 × dpr（`keys::pointer_pos`，含越界钳制）。
- **两级缓存上屏**（`present.rs` 重写）：Rust 侧 `Present::last_bgra` 逐像素比较出**真实脏窗口**；
  只在脏区做 BGRA→RGBA 转换，浏览器侧持久 `ImageData` 前缓冲只改脏窗口；静态界面
  `UploadPlan::Skip`（零通道转换、零跨界调用）；脏面积 > 60% 或块数 > 16 退回整帧。
  **为什么用像素比较而不信 `UiTree` 脏区**：脏区是「组件声明自己变了」的意图，漏标一次就把旧像素永久留在屏幕上。

### `93cf8c9` / `b959ca6` / `286e663`（更早）
- Web 壳页面可用、绑定 getter 修正、`font_m3_prefetch` 时敏测试改成确定性断言；
- Linux 验收 9 → 10 步（整 workspace clippy）；Web 门禁加 wasm 编译 + 体积预算；
- 双平台路线图 `docs/PLAN_T2_T3_2026-11-30.md`。

---

## 3. 能力现状（诚实分级）

「✅ 已验证」= 有自动化断言或真环境实测；「🟡 写了没验」= 代码在但没端到端跑过；「❌ 缺」= 真没有。

| 能力 | T0 Windows | T1 macOS | T2 Linux/X11 | T3 Web | T4 HarmonyOS |
|---|---|---|---|---|---|
| 窗口 / 事件 / 渲染 | ✅ | ❌ 未开始 | ✅（Xvfb + 真窗口用例；运行期 EGL/GLES3 实例化场景 + CPU 回退） | ✅（真 Chrome / Firefox / WebKit；可选 WebGL2 实例化场景 + 2D/纹理分层回退，默认 2D） | ❌ 未开始 |
| IME（中文） | ✅ | ❌ | ✅（IBus，非真机手验） | 🟡（CDP 组字 e2e 已过；单行 input / 多行 textarea 全文代理、组字/换行/全选替换、Chrome AXTree 值/多行/焦点、Firefox/WebKit DOM 代理往返已验；OS 输入法与候选窗待手验） | ❌ |
| DPI / HiDPI | ✅ | — | ✅（XSettings/XRandR） | ✅（本机 dpr=2 实测） | — |
| 剪贴板 | ✅ | ❌ | ✅ | ✅ Chrome / Firefox 真实双向回环；2026-12-06 B2 复跑中 Windows WebKit MiniBrowser 外写也 PASS；权限 / 真实 Safari 未验 | ❌ |
| 文件拖放 | ✅ `WM_DROPFILES` | ❌ | ✅ XDND 四步链路（Enter/Position/Drop/SelectionNotify）+ `XdndLeave` 真窗口集成测试 | ✅ 元数据 e2e（name/size/MIME；浏览器不提供绝对路径） | ❌ |
| 按键释放 / 长按重复 | ✅ `WM_KEYUP` + bit 30 | ❌ | ✅ `KeyRelease` + pressed bitmap / 真实释放时间识别 repeat | ✅ `keyup` + `KeyboardEvent.repeat` | ❌ |
| 多窗口 | ✅ `run_many` | ❌ | ✅ `run_many` | ✅ 同页多 canvas / runtime；Web 独立 OS 弹窗仍 ❌ | ❌ |
| 无障碍 | ✅ UIA + 实机 NVDA 回环/ASR | ❌ | 🟡 AT-SPI（机器可验，**真人听读屏器仍缺**） | 🟡 ARIA 镜像 + 容器委托 click 激活真实控件 + 只读焦点代理 + B1/B2 非敏感单行/多行原生全文代理 + Tab/Shift+Tab 与表格 / TreeView / ListView / Tabs / ComboBox / MenuBar 键盘遍历 + 单/多行敏感值脱敏已过 AXTree + feature-gated 单行/多行可编辑镜像 Chrome CDP 与 Firefox/WebKit DOM 编辑 PASS + 真实 NVDA 镜像“正文变化 + 播报”机器双断言 PASS；跨引擎真实 IME composition / 真人读屏器走查 / 完整角色替换未做 | ❌ |
| 弹窗（独立 OS 窗口） | 🟡 实验性原生表面 | ❌ | 🟡 实验性 `override-redirect` 表面 | ❌ | ❌ |

> **2026-12-04 更新**：Win32 与 X11 已各有实验性原生弹层首切片；窗口内 Overlay
> 仍是默认，Web 仍没有独立 OS 弹层。两者都只承载最上层非模态越界浮层，不复制
> 控件 / 焦点 / 语义树；X11 已实现指针与键盘 grab，弹层内外的鼠标与按键都回灌
> 主树，按键复用主窗口 keymap / IME / repeat；独立键盘焦点与独立无障碍窗口仍未
> 实现。更复杂的跨窗口拖拽和多原生浮层仍需单独立项。

---

## 4. 怎么验证（前四条必跑，第⑤、⑥条可选，第⑦条仅发布前）

```powershell
# 本机磁盘约束：构建和临时产物只能写 F:\Y901\target*
$env:TEMP = 'F:\Y901\target\tmp'
$env:TMP = $env:TEMP
New-Item -ItemType Directory -Force -Path $env:TEMP | Out-Null
$env:CARGO_TARGET_DIR = 'F:\Y901\target'

# ① Windows 门禁（~8 分钟；无 GPU 时加 -SkipGpu）
powershell -File scripts/gate.ps1                       # 期望 GATE EXIT=0

# ② Linux 验收（在 WSL 里，需要 xvfb；快速 14 步 / 全量 16 步）
powershell -File scripts/wsl-linux-verify.ps1 -IsolatedTarget           # 期望所有实际步骤 EXIT_0 + LINUX VERIFY: OK
powershell -File scripts/wsl-linux-verify.ps1 -Full -IsolatedTarget    # 全量含 ui/widgets/workspace，重写 linux-numbers.txt；WSL 默认强制 llvmpipe

# ③ Web 端到端（真 Chrome 无头；需要 www/pkg 与 Node >= 22；当前 32 个阶段）
powershell -File scripts/web-smoke.ps1                  # 期望全量 PASS：非安全上下文/权限拒绝降级 + 多实例 + Fullscreen + WebGL2/2D 对拍 + 上下文恢复 + 原有交互/ARIA/集合/浮层 + 开发者调试
powershell -File scripts/web-template-smoke.ps1         # 期望 [template-smoke] PASS：quit 后 registry=0、rAF 停止、IME 桥删除
powershell -File scripts/gate.ps1 -Online -WebSmoke -WebPerf -A11ySmoke -ReleaseEvidence
# ↑ 发布级 gate：严格 Web smoke + WebPerf（-Enforce）+ A11y smoke + HEAD 绑定证据一并纳入

# ④ 发布就绪（默认包含严格 Web smoke；无浏览器或快速本地检查可加 -SkipWebSmoke）
powershell -File scripts/check-release-readiness.ps1    # 期望自动项全 PASS；BLOCKED 只剩人/凭据/工作树项
powershell -File scripts/check-release-readiness.ps1 -Online -RequireReady -PrePublish
# ↑ 严格发布命令；-PrePublish 会自动给 gate 追加 -WebSmoke -WebPerf -A11ySmoke -ReleaseEvidence。
#   输出必须同时出现 A11Y SMOKE: PASS 与 [web-perf] overall: PASS (enforce=True)；
#   A11Y SMOKE: SKIP 或任一标记缺失都按 FAIL 处理，不能当通过。
#   汇总会新增“A11y smoke（PrePublish）”与“Web perf -Enforce（PrePublish）”两行。
powershell -File scripts/check-release-readiness.ps1 -SkipWebSmoke   # 跳过 Web 专项，仅用于非发布检查

# ⑤ 可选跨浏览器（Playwright；不进入 Rust gate）
powershell -File scripts/web-cross-browser.ps1          # Firefox / WebKit 均 PASS（含 TextArea B2 + 可编辑镜像；仍非 Safari 验收）
node scripts/web-safari-smoke.mjs --self-test           # 原生 Safari 探针自检；macOS 上用 .github/workflows/safari.yml 实跑
node scripts/check-safari-evidence.mjs --self-test      # Safari 证据契约自检

# 下载真实 Safari artifact 并复核（<run-id> 换成 Safari Web workflow 的 run id）
gh run download <run-id> -n safari-web-evidence -D target/safari-web-evidence
node scripts/check-safari-evidence.mjs --dir target/safari-web-evidence --expected-head (git rev-parse HEAD)

# ⑥ 可选真实 NVDA（可见 Chrome + 专用 profile；需本机 NVDA）
powershell -File scripts/nvda-web-smoke.ps1              # 默认隐藏代理；末行 NVDA_WEB_SMOKE_OK
powershell -File scripts/nvda-web-smoke.ps1 -Mirror      # 实验镜像；末行 NVDA_WEB_MIRROR_SMOKE_OK

# ⑦ 发布级真机证据（只在干净工作树采信；旧日志不能补字段）
powershell -File scripts/nvda-a11y-audio-smoke.ps1 -Asr  # 新日志必须含 HEAD/哈希/ASR 段
powershell -File scripts/win32-ime-acceptance.ps1        # 新 result JSON 必须含 provenance/截图哈希；环境 SKIP 只写 skip JSON，不是 PASS
powershell -File scripts/check-release-readiness.ps1 -SkipGate -SkipWebSmoke -SkipPackaging
# ↑ 快速审计；NVDA/IME/Safari 缺证据时必须明确 FAIL
```

重出 `www/pkg`（改动 wasm 侧代码之后必须跑，否则画布还是旧逻辑）：

```powershell
powershell -File scripts/web-build.ps1     # 构建 shell wasm + wasm-bindgen -> www/pkg
```

---

## 5. 欠账与已收口记录（按价值排序）

### 5.1 XDND 四步链路的集成测试（✅ 已完成）
- `crates/y901-backend-x11/tests/real_window.rs` 已有假拖放源：扮演 selection owner，
  在真实 X server（Xvfb）上走完 `Enter → Position → Drop → SelectionNotify`，断言
  产生 `RawEvent::FileDrop`，并回写 `XdndFinished`。
- 同时覆盖 `XdndLeave` 与无关 ClientMessage 不关窗；只有
  `WM_PROTOCOLS + WM_DELETE_WINDOW` 才产生 Close。
- 证据：`docs/evidence/cross-platform/x11-real-window-2026-12-01.log`、
  `docs/evidence/cross-platform/x11-xdnd-2026-12-01.log`。
- 剩余缺口只有**真实桌面文件管理器**（Nautilus/Thunar）手验，不是协议链路缺口。

### 5.2 真机手验清单（需要一台真 Linux 桌面）
- X11 真机：窗口管理器下的拖放（从 Nautilus/Thunar 拖入）、多显示器、HiDPI 双屏、IBus/fcitx5 候选窗。
- Web 真机：缩放手势与移动端触摸惯性、操作系统中文输入法与候选窗，以及真实
  Safari/macOS 与 OS 权限弹窗。真实 Ctrl+C/V 已由 `scripts/web-smoke.ps1` 的 CDP 键盘
  序列覆盖（Y901 ↔ 外部输入框双向回环），双指同时按下也不会产生第二套主指针事件；
  基础单触摸 tap/drag、基础点击、可打印字符/Backspace、焦点隔离、单行 IME 组字/提交、
  多行 TextArea IME 组字/换行/全选替换
  已有机器验收；Tab/Shift+Tab、表格 / TreeView / ListView / Tabs / ComboBox /
  MenuBar 键盘路径也已有机器验收；Fullscreen API 的进入/退出已在无头 Chrome、
  Firefox 与 WebKit MiniBrowser 验证；“无手势进入必须拒绝”仅在 Chrome/CDP
  覆盖，Playwright 因自动激活记为 SKIP。非安全上下文与 CDP 剪贴板权限拒绝已由
  `web-clipboard-degrade-2026-12-02.log` 自动覆盖；OS 权限 UI 与真实 Safari 仍待手验。
- 无障碍：真实 NVDA + 回环 + ASR 已覆盖交互控件；静态列表浏览模式、
  初始告警播报时序、人耳主观自然度仍未覆盖。

### 5.3 弹窗（✅ Win32 / X11 实验性首切片）
- 默认仍是 `UiTree::popups` 的窗口内 Overlay。开启
  `PopupHosting::NativeWhenClipped` 后，只有最上层、非模态且越出客户区的浮层
  请求平台表面；控件、焦点、命中与语义树只有一份。
- Win32：owner-owned、`WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`，鼠标回灌、失焦
  关闭、失败回退，真实 `ComboBox` 越界点击回写已验。
- X11：独立 `override-redirect` 窗口 + 独立连接 / GC / 软光栅器，
  `TranslateCoordinates` 定位、`GrabPointer` 指针抓取、`GrabKeyboard` 键盘抓取、
  弹层内外鼠标与按键回灌、两路抓取冲突后 100ms→2s 退避重试与外部释放后自动恢复、
  失焦关闭与资源清理已在 Xvfb 真服务器验证；弹层关闭会先 `UngrabKeyboard`，
  再 `UngrabPointer`。按键交回主窗口后复用同一套 keymap、IME 与重复键判定。
  合入当轮 `real_window` 25+2 ignored，Linux 全量为 1608 passed（历史记录）。
- 剩余缺口：独立键盘焦点、独立无障碍窗口、跨窗口拖拽、多个同时原生浮层；
  Web 仍只能使用窗口内 Overlay。

---

## 6. 雷区清单（按「踩过的次数」排序）

### 6.1 工具与脚本
| 雷 | 症状 | 正确做法 |
|---|---|---|
| **PowerShell 5.1 `-File` 按 ANSI 解码** | 含中文的 `.ps1` 报一堆**误导性**语法错（如「`&&` 不是语句分隔符」） | 脚本存 **UTF-8 with BOM**（`web-build.ps1` / `web-smoke.ps1` / `wsl-linux-verify.ps1` 都是） |
| **`io.open(p,'w')` 立刻截断** | 后续校验抛异常 → 文件变 **0 字节**（STATUS.md、web-smoke.ps1 各一次） | 先写临时文件再 `os.replace`；或 `git checkout --` 恢复后重来 |
| `wsl -e bash -lc "..."` 吃引号 | 命令被截断，只输出 `---` | 用**单引号**包，或写 `.sh` 文件再 `wsl -e bash <file>`（`wsl-linux-verify.ps1` 采用后者） |
| `cargo` 输出走 stderr + `$ErrorActionPreference='Stop'` | 明明成功却抛 `NativeCommandError` | 临时 `$ErrorActionPreference='Continue'` 再查 `$LASTEXITCODE`（`gate.ps1` 顶部有注释） |
| WSL 与 Windows **共用** `F:\Y901\target` | 先是 cargo 抢锁；更隐蔽的是两边原生 rlib 写进同一 `target/debug`，Windows 随后报 `E0461 expected x86_64-pc-windows-msvc`（本轮真实踩到） | **一律加 `-IsolatedTarget`**，Linux 用 `/tmp/y901-target`；执行 `cargo clean` 后重跑 Windows 门禁 |
| `xvfb-run -a` 是硬要求 | 用 WSLg `DISPLAY=:0` → `CreateWindow BadValue`，**不稳定假失败** | 一律 `xvfb-run -a` |
| **WSL 裸 `xvfb-run` 未禁用 GL** | NVIDIA WSL 驱动在窗口线程退出时触发 TLS 析构 SIGSEGV（栈顶 `nptl_deallocate_tsd`），真实窗口测试会假失败 | 显式 `LIBGL_ALWAYS_SOFTWARE=1 GALLIUM_DRIVER=llvmpipe`；`wsl-linux-verify.ps1` 默认已强制 llvmpipe |
| `/mnt/f` 是 9p | 编译偏慢（增量 3–7s） | 可 `-IsolatedTarget`（WSL 本地 target） |

### 6.2 代码与本仓约定
| 雷 | 说明 |
|---|---|
| **改 `#[test]` 数量必须同步文档数字** | `scripts/sync-doc-numbers.ps1`（无参=实测并重写 `numbers.txt` + 文档；`-Check`=只校验）。漏了门禁会红，且报错看着像「文档没同步」 |
| **改测试名/增删测试文件必须刷 inventory** | `powershell -File scripts/check-test-inventory.ps1 -Update`（逐名比对，不是只比总数） |
| **改手指定的 JS 绑定必须同步 golden** | `crates/y901-backend-web/tests/bindings_golden.rs` 锁 128 个 `js_name` 与 getter/setter/structural 计数；改了要手工更新（**这就是审阅点**） |
| wasm-bindgen 外部类型**不实现 `Clone`** | `state.canvas.clone()` 会沿 `Deref` 退化成 `JsValue`（运行时找不到方法）。持有 `JsValue`，用时 `unchecked_ref::<T>()` |
| **`--dump-dom` 不推进渲染帧** | Chrome 的 dump-dom + virtual-time 下 rAF 与 `ResizeObserver` 都不投递（最小页面实测 `n=0`）。动态尺寸验收必须用真实时间 CDP 探针 |
| `www/pkg` 是**构建产物**（gitignore） | 改 wasm 侧任何代码后跑 `scripts/web-build.ps1`，否则页面还是旧逻辑 |
| 页面 `?v=` 缓存参数 | `www/*.html` 的**每个** `y901_shell.js` / `y901_shell_bg.wasm` 引用都要带同一版 `?v=`；`webgl.html` 用 `cacheTag` 同时拼动态 JS import 与 wasm |
| Web 渲染策略是「局部清屏 + 局部重绘 + 局部上屏」 | 静态帧零绘制 / 零转换 / 零上传；局部帧 `clear_rects()` 后直接 `tree.render()`，full 帧才整屏清屏 + 整树重绘；不要退回无条件 `invalidate_all()` |
| 剪贴板/指针的**时序假设** | 两处都依赖「DOM 事件早于下一帧派发」，改事件循环/改成同步派发会破坏它们（模块文档有完整时序说明） |
| **`putImageData` 脏区重载是 7 个实参** | `(imageData, dx, dy, dirtyX, dirtyY, dirtyW, dirtyH)`。漏掉 `dx/dy` 时 native 编译与首次整帧上传都正常，浏览器第一次局部刷新才报 `Overload resolution failed`；golden 已锁定 |
| **wasm 可达代码禁用 `std::time::Instant::now()`** | `wasm32-unknown-unknown` 会 panic `time not implemented on this platform`；统一用 `web_time::Instant`。宿主单测发现不了，必须靠 wasm/浏览器 e2e |
| **`sync-doc-numbers.ps1` 只同步当前计数，不动历史行** | 带 `Linux` / `历史` / `旧口径` / `当轮` / `<!-- counts-exempt -->` 的行会跳过自动改写；历史数字必须由人保留并加豁免标记，完整 sync 不会再把历史行改成当前值 |
| **行内键值已纳入校验** | `passed=` / `ignored=` / `targets=` / `include_ignored=` 的 `key=N` 形式由 `$inlineFields` 统一检查与改写；新增字段只需在表里加一行，避免“换个写法就漏检” |

---

## 7. 关键文件地图

| 关心的事 | 去哪里看 |
|---|---|
| 全部状态与历史决策 | `docs/STATUS.md`（**倒序**，最新在最上；当前最新是「续一百六十一」） |
| 项目分块与依赖边界 | `docs/ARCHITECTURE_BLOCKS.md`（B0–B9、依赖白名单与演进规则） |
| 0.13 当前开发计划 | `docs/PLAN_0.13.0.md`（契约清债 / 性能门禁 / 桌面应用外壳 / 产品组件 / 参考应用） |
| 0.12 已完成计划 | `docs/PLAN_0.12.0.md`（Text 2.0 / Native Popup 2.0 / Developer Kit / 性能门禁） |
| 双平台历史路线图 | `docs/PLAN_T2_T3_2026-11-30.md` |
| Web 后端设计与限制 | `docs/WASM.md`（D1–D6 决策、§3.3 尺寸监听、§3.6 剪贴板、§3.7 开发者调试、§4 已知限制） |
| 五平台角色与约束 | `docs/PLATFORMS.md`、`docs/CROSS_PLATFORM_PLAN.md` |
| 数字权威 | `docs/evidence/numbers.txt`（Windows）、`linux-numbers.txt`（Linux 计数） |
| 本轮所有新增证据 | `docs/evidence/` 下按 `2026-12-06` 检索；当时 Windows 计数见 `test-baseline.txt`（2162/97/266）与 `test-inventory-check-2026-12-06-m5a.log`（230/2250）；Linux 全量见 `linux-numbers.txt` 与 `cross-platform/linux-verify-2026-12-06-m5a-fixed.log`（带 HEAD/脏树戳，2102/40/266）；Web 最终 smoke 见 `cross-platform/web-smoke-2026-12-06-mirror-editable-semantics.log`（末行 `WEB SMOKE: PASS`）、B2 历史 `web-smoke-2026-12-06-ime-b2-axtree.log`、B1 历史 `web-smoke-2026-12-06-ime-b1.log`、模板生命周期 `web-template-smoke-2026-12-06-final.log`、debug-trace 严格参数 `web-debug-action-trace-browser-2026-12-06-strict.log`；门禁见 `gate-m5a-2026-12-06-current2.log`（GATE OK），`cargo-deny-online-m5a-2026-12-06.log`（在线 fetch 失败，仍 BLOCKED）；2026-12-05 gate/readiness 仅历史对照；历史证据保留用于追溯 | <!-- counts-exempt -->
| NVDA 实机音频验收 | `scripts/nvda-a11y-audio-smoke.ps1`（UIA + NVDA + 回环 + 可选 Whisper）；WAV/ASR JSON 在 `target/`，不提交 |
| Web smoke 的 CDP 探针 | `scripts/web-cdp-probe.mjs`（Node 22+ 内置 WebSocket；`title` / `interaction` / `webgl` / `fullscreen` / `multi` / `debug` / `clipboardnonsecure` / `clipboarddenied` / `focus` / `touch` / `ime` / `keys` / `drop` / `a11y` / `a11y-dock` / `a11y-split` / `a11y-slider` / `a11y-toggles` / `tab` / `table` / `collections` / `tabs` / `composites` / `overlays` 模式） |
| X11 拖放 | `crates/y901-backend-x11/src/xdnd.rs` + `window.rs` 的 `handle_xdnd` |
| Web 上屏 | `crates/y901-backend-web/src/present.rs`（两级缓存 + `damage_rects`）；`src/webgl.rs`（可选 WebGL2 实例化场景；失败时保留同一上下文的 BGRA 纹理上屏） |
| Web 剪贴板 | `crates/y901-backend-web/src/web_clipboard.rs` + `y901-shell/src/clipboard.rs` 的 wasm 分支；wasm 演示页通过 `WidgetClipboard::system()` 注入 |
| Web 真实交互 e2e | `www/interaction.html` + `y901_tree_probe()` / `y901_text_input_probe()` / `y901_event_probe()` / `y901_clipboard_probe()` + CDP `interaction` / `focus` / `touch` / `ime` / `keys` / `drop` 模式；`www/webgl.html` + `y901_renderer_probe()` + CDP `webgl` 模式；`www/multi.html` + 实例级探针 + CDP `multi` 模式；`www/debug.html` + `y901_debug_snapshot_for()` / `y901_debug_set_enabled_for()` / `y901_debug_runtimes()` / `y901_tree_probe_for()` / `y901_tree_action_for()` + CDP `debug` 模式 |
| Web 跨浏览器 | `scripts/web-cross-browser.ps1` + `scripts/web-playwright-smoke.mjs`（Playwright Firefox/WebKit；可选依赖，不进 Rust gate）；原生 Safari 由 `.github/workflows/safari.yml` + `scripts/web-safari-smoke.mjs` 驱动 `safaridriver` |
| 门禁各步 | `scripts/gate.ps1`（每步都有「为什么加这一步」的注释） |

---

## 8. 接手第一小时建议（按顺序）

1. `git status` + `git log --oneline -8`：确认工作树状态、看清最近 8 个提交。
2. `powershell -File scripts/gate.ps1`：确认你拿到的基线是绿的（~8 分钟，先跑起来）。
3. 读 `docs/STATUS.md` 最新几节（续一百三十三~一百三十六）+ 本文档 §3 能力表。
4. `powershell -File scripts/wsl-linux-verify.ps1 -IsolatedTarget`：确认 Linux 侧也能跑（快速 14 步 / 全量 16 步）。
5. 从 [PLAN_0.13.0.md](PLAN_0.13.0.md) 的 M0 开工；当前已发布基线是 `0.12.0`，
   tag `v0.12.0` 指向证据提交 `923b917`。下一轮若改代码，从新的 0.13 分支开始，
   不要移动 `v0.12.0`，也不要重发 `0.12.0`。

---

## 9. 发布状态（`0.12.0`）

`0.12.0` 已于 **2026-12-07** 发布。候选代码提交 A 为 `be8634e`；证据提交
B 为 `923b917`，已推送 `main`；annotated tag object 为 `3924ccad`，指向 B。
`人耳主观听感` 仍明确记为 SKIP，不冒充 PASS：

| 项 | 状态 | 需要什么 / 证据 |
|---|---|---|
| crates.io 凭据 | **PASS** | `cargo login` 已保存 |
| tag `v0.12.0` | **PASS** | annotated tag object `3924ccad`，指向 `923b917` |
| crates.io 上的 `0.12.0` | **PASS** | 12 个 crate 均返回 `0.12.0` 且 `yanked=false` |
| 下游 consumer | **PASS** | 独立工程以 registry 依赖 `y901 = "0.12.0"` 编译通过 |
| docs.rs | **PASS** | 12/12 crate 的 `0.12.0` 页面返回 HTTP 200 |
| GitHub Release | **PASS** | <https://github.com/901548/y901/releases/tag/v0.12.0> |
| 实机 NVDA 播报 | **PASS** | 真实进程 + 默认扬声器回环 + ASR，见 `a11y-nvda-audio-windows-2026-12-01.log` |
| 人耳主观听感 | **SKIP** | ASR 不能替代人耳对重音、停顿、自然度的判断 |

发布记录见 `docs/CRATES_IO.md`；本版说明见 `docs/RELEASE_NOTES_v0.12.0.md`；
上一版说明见 `docs/RELEASE_NOTES_v0.11.0.md`。发布证据见
`docs/evidence/publish-v0.12.0-2026-12-07.log`、
`docs/evidence/crates-io-v0.12.0-2026-12-07.log`、
`docs/evidence/github-release-v0.12.0-2026-12-07.log`、
`docs/evidence/downstream-consumer-v0.12.0-2026-12-07.log`、
`docs/evidence/docsrs-v0.12.0-2026-12-07.log`、
`docs/evidence/ci-923b917-2026-12-07.log`。
